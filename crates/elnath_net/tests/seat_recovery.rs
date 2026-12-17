//! Issued tokens recover their exact seats after the server restarts from its
//! save, over real loopback UDP. One test per binary: Lightyear apps do not
//! share a process across test threads.
mod common;

use bevy_app::{App, AppExit};
use bevy_ecs::prelude::With;
use common::{KEY, SEATS, addr, manual};
use elnath_core::PositionMm;
use elnath_net::*;
use elnath_sim::{Atlas, RegionIntent};
use lightyear::prelude::{Connected, server::ClientOf};
use std::net::UdpSocket;
use std::time::Duration;

const SEED: u64 = 8;
const SEATS_IN_ZONE: usize = 2;
const TTL_SECS: u64 = 3_600;

fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port()
}

struct Udp {
    server: App,
    port: u16,
    clients: Vec<App>,
}

impl Udp {
    fn start(atlas: Atlas, save: Option<std::path::PathBuf>) -> Self {
        let port = free_port();
        let mut server = server(atlas, KEY, SEATS, Some(addr(port)));
        if let Some(path) = save {
            enable_saves::<ZoneServer>(&mut server, path);
        }
        Self {
            server: manual(server),
            port,
            clients: Vec::new(),
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    /// Datagrams cross the kernel, so each frame waits a moment for delivery.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Udp) -> bool) {
        for _ in 0..600 {
            if done(self) {
                return;
            }
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("timed out waiting for {what}");
    }

    /// Connect with a token pasted as `--token` hex, as the desktop does.
    fn join(&mut self, hex: &str) -> usize {
        let token = SeatToken::from_hex(hex).unwrap();
        let mut client = manual(client());
        join_udp(
            &mut client,
            credentials(addr(self.port), KEY, &token).unwrap(),
        )
        .unwrap();
        self.clients.push(client);
        self.clients.len() - 1
    }

    fn seated(&mut self, who: usize) -> Option<(u16, PositionMm)> {
        let view = ZoneView::read(&mut self.clients[who]);
        Some((view.owner.as_ref()?.slot, view.me()?))
    }

    fn actor(&self, slot: usize) -> PositionMm {
        self.zone().sim(slot).unwrap().actor(slot).unwrap()
    }
}

#[test]
fn issued_tokens_recover_their_exact_seats_after_a_saved_restart_over_udp() {
    let path =
        std::env::temp_dir().join(format!("elnath-seat-recovery-{}.save", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let now = unix_now();
    let ren = SeatToken::issue(&SEATS, Some(1), 41, now, TTL_SECS)
        .unwrap()
        .to_hex();
    let mio = SeatToken::issue(&SEATS, Some(0), 42, now, TTL_SECS)
        .unwrap()
        .to_hex();

    // First run: Ren joins first and still gets seat 1, then walks away from
    // the spawn point so the two seats hold different saved state.
    let fresh = load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap();
    let mut first = Udp::start(fresh, Some(path.clone()));
    let r = first.join(&ren);
    first.until("Ren on seat 1", |udp| {
        udp.seated(r).is_some_and(|(slot, _)| slot == 1)
    });
    let spawn = first.actor(1);
    let seq = submit(&mut first.clients[r], RegionIntent::Move([75, 0, 0]), 40).unwrap();
    first.until("the walk", |udp| {
        let view = ZoneView::read(&mut udp.clients[r]);
        view.owner
            .is_some_and(|owner| owner.seq == seq && owner.remaining == 0)
    });
    let m = first.join(&mio);
    first.until("Mio on seat 0", |udp| {
        udp.seated(m).is_some_and(|(slot, _)| slot == 0)
    });
    // Settle any landing, then checkpoint on exit as Ctrl+C does.
    for _ in 0..30 {
        first.server.update();
    }
    first.server.world_mut().write_message(AppExit::Success);
    first.server.update();
    let (ren_saved, mio_saved) = (first.actor(1), first.actor(0));
    assert_ne!(ren_saved, mio_saved);
    assert_ne!(ren_saved, spawn);
    let zone = first.zone();
    assert_eq!(zone.fault(), None);
    let replayed = replay(
        Atlas::new(SEED, SEATS_IN_ZONE, elnath_worldgen::generate).unwrap(),
        zone.frames(),
    )
    .unwrap();
    assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
    let saved_digest = zone.atlas().digest().unwrap();
    drop(first);

    // Second run from the save, on a new port, with no peer memory. Ren joins
    // first again. Join order would hand Ren seat 0 and Mio's state.
    let restored = load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap();
    assert_eq!(restored.digest().unwrap(), saved_digest);
    let mut second = Udp::start(restored, None);
    // Ren's token edited to claim seat 0 is refused and seat 0 stays empty.
    let mut edited = SeatToken::from_hex(&ren).unwrap();
    edited.seat = Some(0);
    let e = second.join(&edited.to_hex());
    second.until("the forged claim", |udp| udp.zone().refused() == 1);
    assert_eq!(
        second.zone().refusals().last(),
        Some(&(PeerId::Netcode(41), Refusal::Forged))
    );
    assert!(!second.zone().connected(0));
    assert!(ZoneView::read(&mut second.clients[e]).owner.is_none());
    leave(&mut second.clients[e]);
    second.until("the forged link to close", |udp| {
        let world = udp.server.world_mut();
        world
            .query_filtered::<(), (With<ClientOf>, With<Connected>)>()
            .iter(world)
            .count()
            == 0
    });

    let r = second.join(&ren);
    second.until("Ren back on seat 1", |udp| udp.seated(r).is_some());
    assert_eq!(second.seated(r), Some((1, ren_saved)));
    let m = second.join(&mio);
    second.until("Mio back on seat 0", |udp| udp.seated(m).is_some());
    assert_eq!(second.seated(m), Some((0, mio_saved)));
    assert_eq!(second.zone().slot(PeerId::Netcode(41)), Some(1));
    assert_eq!(second.zone().slot(PeerId::Netcode(42)), Some(0));

    // The restored session replays from its own starting checkpoint.
    let zone = second.zone();
    assert_eq!(zone.fault(), None);
    let replayed = replay(
        load_atlas(Some(&path), SEED, SEATS_IN_ZONE).unwrap(),
        zone.frames(),
    )
    .unwrap();
    assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
    std::fs::remove_file(&path).unwrap();
}
