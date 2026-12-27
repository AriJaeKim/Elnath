//! The world fence and `--restore-backup` against the real `elnath_server`. One
//! test per binary: see `convergence.rs`.
#[path = "common/child.rs"]
mod child;
mod common;

use bevy_app::App;
use child::{Running, drain, lines_of, output_within, receive_until};
use common::{addr, mark_file, seat_file, udp::free_port};
use elnath_net::*;
use std::{
    fs,
    path::{Path, PathBuf},
    process,
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};

/// For anything a healthy server does in a few seconds.
const LIMIT: Duration = Duration::from_secs(60);

fn command(args: &[&str], save: &Path) -> process::Command {
    let mut command = process::Command::new(env!("CARGO_BIN_EXE_elnath_server"));
    command.args(args).arg("--save").arg(save);
    command
}

/// `--world-id` and `--min-generation` for `revision`.
fn fence(revision: WorldRevision) -> [String; 4] {
    let WorldRevision {
        world_id,
        generation,
    } = revision;
    let [id, generation] = [world_id.to_string(), generation.to_string()];
    [
        "--world-id".into(),
        id,
        "--min-generation".into(),
        generation,
    ]
}

/// Start a server and wait until it names the world it serves. Also returns the
/// lines it prints after that.
fn serve(port: u16, save: &Path, extra: &[String]) -> (Running, Receiver<String>) {
    let bind = format!("127.0.0.1:{port}");
    let mut command = command(&["--bind", &bind, "--max-players", "2"], save);
    let mut server = Running::spawn(command.args(extra));
    let errors = drain(server.0.stderr.take().unwrap());
    let lines = lines_of(server.0.stdout.take().unwrap());
    let banner = receive_until(&lines, LIMIT, |line| line.starts_with("Serving world "));
    if !banner
        .last()
        .is_some_and(|l| l.starts_with("Serving world "))
    {
        server.stop();
        panic!("{banner:?} {}", errors.join().unwrap());
    }
    (server, lines)
}

/// The atlas and its seat file, read as one state.
fn files(save: &Path) -> [Vec<u8>; 2] {
    [fs::read(save).unwrap(), fs::read(seat_file(save)).unwrap()]
}

/// The server must exit with an error and leave both files alone. Returns the
/// error.
fn refuses(save: &Path, extra: &[String]) -> String {
    let before = files(save);
    let bind = format!("127.0.0.1:{}", free_port());
    let mut command = command(&["--bind", &bind, "--max-players", "2"], save);
    let (status, output, error) = output_within(command.args(extra), LIMIT);
    assert_eq!(status.and_then(|s| s.code()), Some(1), "{output} {error}");
    assert!(!output.contains("Serving world "), "{output}");
    assert!(!error.is_empty());
    assert!(files(save) == before);
    error
}

fn put(save: &Path, [atlas, seats]: &[Vec<u8>; 2]) {
    fs::write(save, atlas).unwrap();
    fs::write(seat_file(save), seats).unwrap();
}

/// Join seat 0 with a token fenced to `expected`. None if the link ends without
/// ever carrying an owner state. The server runs in real time, so this does too.
fn join(port: u16, expected: WorldRevision) -> Option<ZoneView> {
    let mut client: App = client();
    client.finish();
    client.cleanup();
    let token = SeatToken::issue(&LOOPBACK_SEAT_KEY, Some(0), 41, unix_now(), 3600).unwrap();
    let auth = credentials_with_fence(
        addr(port),
        LOOPBACK_KEY,
        &token,
        elnath_core::RulesRegistry::builtin().rules_digest(),
        WorldFence::at_least(expected),
    );
    join_udp(&mut client, auth.unwrap()).unwrap();
    let deadline = Instant::now() + LIMIT;
    loop {
        client.update();
        let view = ZoneView::read(&mut client);
        if view.owner.is_some() && view.stamp.is_some() {
            return Some(view);
        }
        if Owner::disconnected(&client) {
            return None;
        }
        assert!(Instant::now() < deadline, "timed out joining");
        thread::sleep(Duration::from_millis(2));
    }
}

/// The revision the files on disk hold.
fn revision(save: &Path) -> WorldRevision {
    load_zone(save, 8, 2).unwrap().1.revision()
}

#[test]
fn a_restored_backup_is_refused_until_it_becomes_a_new_world() {
    let dir: PathBuf = std::env::temp_dir().join(format!("elnath-fence-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let save = dir.join("zone.save");

    // A new world, stopped after its first commit. Keep a backup of it.
    let port = free_port();
    let (mut server, _) = serve(port, &save, &[]);
    let deadline = Instant::now() + LIMIT;
    while !save.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for a save");
        thread::sleep(Duration::from_millis(20));
    }
    server.stop();
    let old = revision(&save);
    assert!(!old.world_id.is_unbound() && old.generation > 0);
    let backup = files(&save);

    // Serve it until the next checkpoint, so the backup is one generation old.
    let marked = fs::read(mark_file(&save)).unwrap();
    let (mut server, _) = serve(free_port(), &save, &fence(old));
    let deadline = Instant::now() + LIMIT;
    while fs::read(mark_file(&save)).is_ok_and(|mark| mark == marked) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a checkpoint"
        );
        thread::sleep(Duration::from_millis(20));
    }
    server.stop();
    let next = revision(&save);
    assert_eq!(next.world_id, old.world_id);
    assert_eq!(next.generation, old.generation + 1);
    let newest = files(&save);

    // An operator puts the backup back and names no fence. Serving it would
    // reach the generation its players expect without their progress.
    put(&save, &backup);
    let error = refuses(&save, &[]);
    assert!(error.contains("--restore-backup"), "{error}");
    refuses(&save, &fence(old));
    // Losing the mark as well does not hide it: the start must name a fence.
    let mark = fs::read(mark_file(&save)).unwrap();
    fs::remove_file(mark_file(&save)).unwrap();
    let error = refuses(&save, &[]);
    assert!(error.contains("--min-generation"), "{error}");
    refuses(&save, &fence(next));
    assert!(!mark_file(&save).exists());
    fs::write(mark_file(&save), mark).unwrap();
    put(&save, &newest);

    // The same world goes on. Its players see the id and no older generation.
    let port = free_port();
    let (mut server, _) = serve(port, &save, &fence(next));
    let seen = join(port, next).expect("a seat in the same world");
    let stamp = seen.stamp.unwrap().revision();
    assert_eq!(stamp.world_id, old.world_id);
    assert!(stamp.generation >= next.generation, "{stamp} {next}");
    assert_eq!(seen.owner.unwrap().world_id, old.world_id);
    server.stop();
    let latest = revision(&save);
    assert!(latest.generation >= stamp.generation);

    // Putting the backup in place loses commits, so the fence stops it.
    put(&save, &backup);
    refuses(&save, &fence(latest));

    // Accepting it leaves the atlas alone and starts another world.
    let (status, output, error) = output_within(&mut command(&["--restore-backup"], &save), LIMIT);
    assert_eq!(status.and_then(|s| s.code()), Some(0), "{error}");
    let new = revision(&save);
    assert_eq!(output.trim_end(), format!("Restored as {new}"));
    assert_eq!(new.generation, 1);
    assert!(new.world_id != old.world_id && !new.world_id.is_unbound());
    let after = files(&save);
    assert!(after[0] == backup[0] && after[1] != backup[1]);

    // The old world stays refused, by the server and by its clients' tokens.
    refuses(&save, &fence(latest));
    refuses(&save, &fence(old));
    let port = free_port();
    let (mut server, lines) = serve(port, &save, &fence(new));
    assert!(join(port, old).is_none());
    let reason = Refusal::WrongWorld.to_string();
    let refusal = receive_until(&lines, LIMIT, |line| line.ends_with(&reason));
    assert!(
        refusal.last().is_some_and(|line| line.ends_with(&reason)),
        "{refusal:?}"
    );
    let seen = join(port, new).expect("a seat in the restored world");
    assert_eq!(seen.stamp.unwrap().world_id, new.world_id);
    server.stop();
    fs::remove_dir_all(dir).unwrap();
}
