//! Loopback harness shared by the seat admission, road and restart tests.
use super::{KEY, SEATS, addr, manual};
use bevy_app::App;
use bevy_ecs::prelude::With;
use elnath_core::{Intent, PositionMm};
use elnath_net::*;
use elnath_sim::{Atlas, ExpeditionPack, RegionIntent};
use lightyear::prelude::{Connected, server::ClientOf};
use std::net::UdpSocket;
use std::time::Duration;

pub fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port()
}

pub fn turn(id: u64, action: Intent) -> RegionIntent {
    RegionIntent::Expedition { id, action }
}

/// Updates that outlast netcode's three-second timeout. Until then it reserves
/// the client id of a link the zone closed.
pub const NETCODE_TIMEOUT_UPDATES: usize = 200;

pub struct Udp {
    pub server: App,
    pub port: u16,
    key: Key,
    pub clients: Vec<App>,
}

impl Udp {
    pub fn start(atlas: Atlas, save: Option<std::path::PathBuf>) -> Self {
        let port = free_port();
        let save = save.map(|path| {
            let (loaded, save) = load_zone(&path, atlas.seed(), atlas.actors()).unwrap();
            assert_eq!(loaded.digest().unwrap(), atlas.digest().unwrap());
            save
        });
        let mut server = server(atlas, KEY, SEATS, Some(addr(port)));
        if let Some(save) = save {
            enable_zone_saves(&mut server, save);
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

    pub fn connect(&mut self, slot: u16) -> usize {
        let token =
            SeatToken::issue(&SEATS, Some(slot), 41 + u64::from(slot), unix_now(), 3600).unwrap();
        let who = self.join(&token.to_hex());
        self.until("issued seat", |u| {
            u.seated(who).is_some_and(|(s, _)| s == slot)
        });
        who
    }

    pub fn pause(&mut self, paused: bool) {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(paused);
    }

    pub fn owner(&mut self, who: usize) -> OwnerState {
        ZoneView::read(&mut self.clients[who]).owner.unwrap()
    }

    pub fn pack(&mut self, who: usize) -> ExpeditionPack {
        self.owner(who).expedition.unwrap()
    }

    pub fn finish(&mut self, who: usize, seq: u32) -> Result<(), String> {
        self.until("turn acknowledgement", |u| {
            let state = u.owner(who);
            state.seq == seq && state.remaining == 0
        });
        if let Some(error) = self.owner(who).rejected.filter(|r| r.seq == seq) {
            return Err(error.reason);
        }
        Ok(())
    }

    pub fn play(&mut self, who: usize, id: u64, action: Intent) -> Result<(), String> {
        let seq = submit(&mut self.clients[who], turn(id, action), 1).unwrap();
        self.finish(who, seq)
    }

    pub fn converge(&mut self, players: &[(usize, usize)]) {
        self.pause(true);
        let zone = self.zone();
        let atlas = zone.atlas();
        let stamp = ZoneStamp {
            bridge: atlas.bridge(),
            tick: atlas.tick(),
            digest: atlas.digest().unwrap(),
            rules_digest: atlas.rules_digest(),
            world_id: zone.world_id(),
            world_generation: zone.world_generation(),
        };
        self.until("public board, digest and private inventories", |u| {
            players.iter().all(|&(who, slot)| {
                let view = ZoneView::read(&mut u.clients[who]);
                view.stamp.as_ref() == Some(&stamp)
                    && view.owner.is_some_and(|o| {
                        usize::from(o.slot) == slot
                            && Some(&o.inventory) == u.zone().sim(slot).unwrap().inventory(slot)
                            && o.expedition == u.zone().atlas().expedition_pack(slot)
                    })
            })
        });
        assert_eq!(self.zone().fault(), None);
        self.pause(false);
    }

    pub fn updates(&mut self, count: usize) {
        let mut left = count;
        self.until("updates", |_| {
            let done = left == 0;
            left = left.saturating_sub(1);
            done
        });
    }

    /// Leave after a refusal, then wait for netcode to release the client id
    /// before another handshake. The zone closed the link when it refused it, so
    /// the client's own disconnect packet no longer releases the id.
    pub fn leave_refused(&mut self, who: usize) {
        let world = self.server.world_mut();
        let mut open = world.query_filtered::<(), (With<ClientOf>, With<Connected>)>();
        assert_eq!(open.iter(world).count(), 0, "refused link stayed open");
        leave(&mut self.clients[who]);
        self.updates(NETCODE_TIMEOUT_UPDATES);
    }

    pub fn seated(&mut self, who: usize) -> Option<(u16, PositionMm)> {
        let view = ZoneView::read(&mut self.clients[who]);
        Some((view.owner.as_ref()?.slot, view.me()?))
    }

    pub fn actor(&self, slot: usize) -> PositionMm {
        self.zone().sim(slot).unwrap().actor(slot).unwrap()
    }
}
