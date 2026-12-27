//! Shared by each test binary. Not every binary uses every helper.
#![allow(dead_code)]
pub mod udp;
use bevy_app::App;
use bevy_time::TimeUpdateStrategy;
use elnath_net::*;
use elnath_sim::*;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};
#[allow(unused_imports)]
pub use udp::Udp;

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

/// Where a server keeps the seat numbers of this save.
pub fn seat_file(save: &Path) -> PathBuf {
    let mut path = save.as_os_str().to_owned();
    path.push(".seats");
    path.into()
}

/// Where a server keeps the newest generation it committed to this save.
pub fn mark_file(save: &Path) -> PathBuf {
    let mut path = save.as_os_str().to_owned();
    path.push(".mark");
    path.into()
}

/// Observe the writer without opening the save for recovery. Renames and
/// sharing violations can make any one sample incomplete, so retry the lot.
pub fn wait_for_commit(save: &std::path::Path, generation: u64, limit: std::time::Duration) {
    use std::{
        thread,
        time::{Duration, Instant},
    };

    let committed = || {
        let read = |path| serde_json::from_slice::<serde_json::Value>(&fs::read(path).ok()?).ok();
        let mark = read(mark_file(save))?;
        let mark = &mark[1];
        if mark.get("pending_atlas").is_some() || mark["generation"].as_u64()? < generation {
            return None;
        }
        let seats = read(seat_file(save))?;
        let seats = &seats[1];
        let latest = &seats["checkpoints"][0];
        let hash = blake3::hash(&fs::read(save).ok()?).to_hex();
        (mark["world_id"].as_str()? == seats["world_id"].as_str()?
            && mark["generation"] == latest["generation"]
            && latest["atlas"].as_str()? == hash.as_str())
        .then_some(())
    };
    let deadline = Instant::now() + limit;
    while committed().is_none() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for generation {generation}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Delete a server's save. False if none of its files was there.
pub fn remove_zone_save(save: &Path) -> bool {
    [save, &seat_file(save), &mark_file(save)].map(|path| fs::remove_file(path).is_ok())
        != [false; 3]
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
