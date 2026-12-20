//! Shared by each test binary. Not every binary uses every helper.
#![allow(dead_code)]
use bevy_app::App;
use bevy_time::TimeUpdateStrategy;
use elnath_net::*;
use elnath_sim::*;
use std::{
    net::{SocketAddr, UdpSocket},
    time::Duration,
};

pub const KEY: Key = [7; 32];
pub const SEATS: SeatKey = [9; 32];
const COTTAGE: [i32; 2] = [12_000, 12_000];
const FORGE: [i32; 2] = [22_000, 12_000];

/// The `elnath_sim` crafting fixture: a cottage and a forge on flat ground 32 m
/// wide, reeds from 12 m to 20 m, clay west of that and ore east of it.
pub const HOME: RegionId = RegionId {
    seed: 3,
    x: 0,
    z: 0,
};

pub fn hamlet(actors: usize) -> Atlas {
    Atlas::new(HOME.seed, actors, source).unwrap()
}

pub fn source(id: RegionId) -> Result<WorldBundle, &'static str> {
    let lot = |slot| LotId { region: id, slot };
    let resident = |slot: u8, name: &str, personality, background| elnath_core::Resident {
        npc: Npc {
            id: NpcId::Resident(lot(slot)),
            personality,
            background,
            motivation: Motivation::TeachAnApprentice,
            memories: vec![Memory::Settled(lot(slot))],
        },
        name: name.to_string(),
        secondary_trait: Personality::Curious,
        history: format!("{name} came over the pass."),
        daily_drive: format!("{name} keeps the kiln warm."),
        home: lot(slot),
        workplace: lot(slot),
    };
    let building = |slot: u8, kind, [x, z]: [i32; 2], [hx, hz]: [i32; 2], resident| Building {
        id: lot(slot),
        base: PositionMm([x, 0, z]),
        kind,
        size_mm: [2 * hx as u32, 3_000, 2 * hz as u32],
        layers: Vec::new(),
        resident,
    };
    let (grass, dirt, rock) = ([255, 0, 0, 0], [0, 255, 0, 0], [0, 0, 255, 0]);
    let row = [grass, dirt, grass, rock, rock];
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 5,
        spacing_mm: 8_000,
        water_mm: vec![None; 25],
        heights_mm: vec![0; 25],
        biome_weights: (0..5).flat_map(|_| row).collect(),
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([COTTAGE[0], 0, COTTAGE[1]]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![
                building(
                    0,
                    BuildingKind::Cottage,
                    COTTAGE,
                    [2_500, 3_000],
                    resident(0, "Ren", Personality::Patient, Background::RiverPotter),
                ),
                building(
                    1,
                    BuildingKind::Forge,
                    FORGE,
                    [3_000, 3_000],
                    resident(1, "Mio", Personality::Sociable, Background::TravellingSmith),
                ),
            ],
        },
    })
    .map_err(|_| "invalid hamlet")
}

/// Advance by exactly one tick per `update`, whatever the wall clock says.
pub fn manual(mut app: App) -> App {
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app
}

/// Netcode credentials carrying a seat token for `seat`, signed with `key`.
/// A real deployment issues these from a login service.
pub fn seat(key: &SeatKey, seat: Option<u16>, client_id: u64, port: u16) -> Authentication {
    let token = SeatToken::issue(key, seat, client_id, unix_now(), 3_600).unwrap();
    credentials(addr(port), KEY, &token).unwrap()
}

/// Client `n` claims seat `n - 1`, so ids 1 and 2 take slots 0 and 1.
pub fn token(client_id: u64, port: u16) -> Authentication {
    seat(&SEATS, Some(client_id as u16 - 1), client_id, port)
}

/// The server address the netcode token names.
pub fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port()
}

pub struct Udp {
    pub server: App,
    pub port: u16,
    pub clients: Vec<App>,
}

impl Udp {
    pub fn start(atlas: Atlas, save: Option<std::path::PathBuf>) -> Self {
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
            credentials(addr(self.port), KEY, &token).unwrap(),
        )
        .unwrap();
        self.clients.push(client);
        self.clients.len() - 1
    }

    pub fn seated(&mut self, who: usize) -> Option<(u16, PositionMm)> {
        let view = ZoneView::read(&mut self.clients[who]);
        Some((view.owner.as_ref()?.slot, view.me()?))
    }

    pub fn actor(&self, slot: usize) -> PositionMm {
        self.zone().sim(slot).unwrap().actor(slot).unwrap()
    }
}
