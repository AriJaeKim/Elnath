//! A failed expedition checkpoint must not publish the turn or replace the
//! last durable save on exit. One test per binary: Lightyear apps do not share
//! a process across test threads.
mod common;

use bevy_app::AppExit;
use bevy_ecs::prelude::Messages;
use common::{SEATS, Udp};
use elnath_net::*;
use elnath_sim::{Intent, RegionIntent};
use std::fs;

const SEED: u64 = 8;
const PLAYERS: usize = 2;

fn stamp(u: &mut Udp) -> ZoneStamp {
    let world = u.server.world_mut();
    world.query::<&ZoneStamp>().single(world).unwrap().clone()
}

fn join(u: &mut Udp) -> usize {
    let token = SeatToken::issue(&SEATS, Some(0), 41, unix_now(), 3_600).unwrap();
    let who = u.join(&token.to_hex());
    u.until("seat 0", |u| u.seated(who).is_some());
    who
}

fn owner(u: &mut Udp, who: usize) -> OwnerState {
    ZoneView::read(&mut u.clients[who]).owner.unwrap()
}

/// Submit under the next unused ID the server reported to this seat.
fn send(u: &mut Udp, who: usize, action: Intent) -> u32 {
    let id = owner(u, who).expedition.unwrap().next_id().unwrap();
    let intent = RegionIntent::Expedition { id, action };
    submit(&mut u.clients[who], intent, 1).unwrap()
}

fn acknowledged(u: &mut Udp, who: usize, seq: u32) {
    u.until("acknowledgement", |u| {
        let state = owner(u, who);
        state.seq == seq && state.remaining == 0
    });
    assert_eq!(owner(u, who).rejected, None);
}

#[test]
fn failed_turn_checkpoint_faults_the_zone_and_keeps_the_last_durable_save() {
    let dir = std::env::temp_dir().join(format!(
        "elnath-checkpoint-{}-{}",
        std::process::id(),
        unix_now()
    ));
    let aside = std::env::temp_dir().join(format!(
        "elnath-checkpoint-aside-{}-{}",
        std::process::id(),
        unix_now()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("zone.save");
    let fresh = load_atlas(None, SEED, PLAYERS).unwrap();
    let mut u = Udp::start(fresh, Some(path.clone()));
    let a = join(&mut u);
    let seq = send(&mut u, a, Intent::Join);
    acknowledged(&mut u, a, seq);
    assert_eq!(u.zone().atlas().expedition_revision(), 1);

    // Move the parent directory aside so the real write fails while the last
    // durable save stays intact and ready to restore.
    let durable = fs::read(&path).unwrap();
    fs::rename(&dir, &aside).unwrap();
    let acknowledged_seq = owner(&mut u, a).seq;
    send(&mut u, a, Intent::Cache);
    let mut published = stamp(&mut u);
    u.until("checkpoint fault", |u| {
        if u.zone().fault().is_some() {
            return true;
        }
        published = stamp(u);
        false
    });
    assert_eq!(u.zone().fault(), Some("Expedition checkpoint failed"));
    let exits = u.server.world().resource::<Messages<AppExit>>();
    assert!(exits.get_cursor().read(exits).any(AppExit::is_error));
    // The turn ran in memory only. The board, the owner and the disk keep the
    // state before it.
    assert_eq!(u.zone().atlas().expedition_revision(), 2);
    assert!(u.zone().atlas().tick() > published.tick);
    assert_eq!(stamp(&mut u), published);

    // Restore the directory so the path is writable again. No exit, including
    // Ctrl+C, may save the unacknowledged turn.
    fs::rename(&aside, &dir).unwrap();
    assert_eq!(fs::read(&path).unwrap(), durable);
    for exit in [AppExit::Success, AppExit::from_code(130), AppExit::error()] {
        u.server.world_mut().write_message(exit);
        for _ in 0..5 {
            u.server.update();
            u.clients[a].update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(fs::read(&path).unwrap(), durable);
    }
    assert_eq!(stamp(&mut u), published);
    let state = owner(&mut u, a);
    assert_eq!(state.seq, acknowledged_seq);
    assert!(!state.expedition.unwrap().ingredients);
    drop(u);

    // The operation was never durable, so its ID is free after a restart.
    let restored = load_atlas(Some(&path), SEED, PLAYERS).unwrap();
    assert_eq!(restored.expedition_revision(), 1);
    let mut u = Udp::start(restored, Some(path.clone()));
    let a = join(&mut u);
    let pack = owner(&mut u, a).expedition.unwrap();
    assert!(pack.enrolled && !pack.ingredients);
    assert_eq!(pack.last_id, Some(0));
    let seq = send(&mut u, a, Intent::Cache);
    acknowledged(&mut u, a, seq);
    assert!(owner(&mut u, a).expedition.unwrap().ingredients);
    drop(u);
    let saved = load_atlas(Some(&path), SEED, PLAYERS).unwrap();
    assert_eq!(saved.expedition_revision(), 2);
    assert!(common::remove_zone_save(&path));
    fs::remove_dir(&dir).unwrap();
}
