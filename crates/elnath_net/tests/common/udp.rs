//! Loopback harness shared by the seat admission and restart tests.
use super::{KEY, SEATS, addr, manual};
use bevy_app::App;
use bevy_ecs::prelude::With;
use elnath_core::PositionMm;
use elnath_net::*;
use elnath_sim::Atlas;
use lightyear::prelude::{Connected, server::ClientOf};
use std::net::UdpSocket;
use std::time::Duration;

pub fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port()
}

pub struct Udp {
    pub server: App,
    pub port: u16,
    key: Key,
    pub clients: Vec<App>,
}

impl Udp {
    pub fn start(atlas: Atlas, save: Option<std::path::PathBuf>) -> Self {
        let port = free_port();
        let mut server = server(atlas, KEY, SEATS, Some(addr(port)));
        if let Some(path) = save {
            enable_saves::<ZoneServer>(&mut server, path);
        }
        Self::from_app(server, port, KEY)
    }

    pub fn from_app(server: App, port: u16, key: Key) -> Self {
        Self {
            server: manual(server),
            port,
            key,
            clients: Vec::new(),
        }
    }

    pub fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    /// Datagrams cross the kernel, so each frame waits a moment for delivery.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Udp) -> bool) {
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
    pub fn join(&mut self, hex: &str) -> usize {
        let token = SeatToken::from_hex(hex).unwrap();
        let mut client = manual(client());
        join_udp(
            &mut client,
            credentials(addr(self.port), self.key, &token).unwrap(),
        )
        .unwrap();
        self.clients.push(client);
        self.clients.len() - 1
    }

    /// Wait for netcode to release the client id before another handshake.
    pub fn leave_last_link(&mut self, who: usize) {
        leave(&mut self.clients[who]);
        self.until("last link to close", |udp| {
            let world = udp.server.world_mut();
            world
                .query_filtered::<(), (With<ClientOf>, With<Connected>)>()
                .iter(world)
                .next()
                .is_none()
        });
    }

    pub fn seated(&mut self, who: usize) -> Option<(u16, PositionMm)> {
        let view = ZoneView::read(&mut self.clients[who]);
        Some((view.owner.as_ref()?.slot, view.me()?))
    }

    pub fn actor(&self, slot: usize) -> PositionMm {
        self.zone().sim(slot).unwrap().actor(slot).unwrap()
    }
}
