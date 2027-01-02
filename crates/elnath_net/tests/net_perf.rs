//! Byte pins for everything `elnath_net` sends or stores, and the release
//! profile of the code that produces those bytes.
//!
//! The pins were recorded before the first optimization. If one changes, the
//! wire or save format changed. That needs a new `PROTOCOL_ID` or schema, never
//! a new hash here.
//!
//! cargo test --release --locked -p elnath_net --test net_perf -- --ignored --nocapture --test-threads=1
mod common;

use bevy_app::{App, AppExit, FixedUpdate, Update};
use bevy_replicon::postcard;
use common::{HOME, KEY, SEATS, hamlet, manual, remove_zone_save, seat_file, token};
use elnath_core::{Actor, Command, Intent, LotId, NpcId, PositionMm, Receipt};
use elnath_net::{
    tx_store::{Delivery, FileTransactionalStore, TransactionalStore},
    *,
};
use elnath_sim::{Atlas, Commission, ItemKind, ListingId, RegionIntent};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs,
    hint::black_box,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

// Every thread counts, in case an engine schedule ever leaves this one.
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

/// Forwards to the system allocator. Linked into this test binary only.
struct Counting;

fn count(size: usize) {
    ALLOCS.fetch_add(1, Relaxed);
    BYTES.fetch_add(size as u64, Relaxed);
}

// SAFETY: every call goes to `System` with unchanged arguments. Counting
// touches only atomics and never allocates or unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn wire(value: &impl Serialize) -> Vec<u8> {
    let mut buffer = [0; 4096];
    postcard::to_slice(value, &mut buffer).unwrap().to_vec()
}

const LOT: LotId = LotId {
    region: HOME,
    slot: 1,
};
const NPC: NpcId = NpcId::Resident(LOT);
const WORLD: WorldInstanceId = WorldInstanceId::from_bytes([0xA5; 16]);

fn intents() -> Vec<RegionIntent> {
    use RegionIntent::*;
    vec![
        Move([75, 0, -75]),
        Greet(NPC),
        Help(NPC),
        Gather,
        Craft(ItemKind::Pot),
        Gift(NPC, 3),
        UseItem(2),
        Expedition {
            id: 9,
            action: Intent::DeliverAt(7),
        },
        Barter {
            payment: [0, 1],
            wanted: ItemKind::Ore,
        },
        Buy {
            payment: [0, 1, 2],
            listing: ListingId {
                maker: LOT,
                tick: 1 << 40,
            },
        },
        Dodge([-3, 4]),
        UseSkill {
            skill: elnath_core::PRIMITIVE_LIGHT_STRIKE,
            target: Some(elnath_sim::Target::Actor(1)),
            aim: [1, 0],
        },
        CraftAction {
            recipe: elnath_core::RECIPE_BLADE,
            step: elnath_core::CraftStep::Start,
            option: elnath_core::craft_session::StepOption::None,
            catalyst: elnath_core::craft_session::Catalyst::None,
        },
        AdvanceClass {
            class: elnath_core::CLASS_BLADESMITH,
            confirm: true,
        },
        SetFocus {
            slot: 0,
            discipline: Some(elnath_core::DISCIPLINE_HAIRSTYLING),
        },
        DuelAccept {
            challenger: 1,
            duel_id: 9,
        },
        TogglePvp { enabled: true },
    ]
}

/// An owner state with every optional part present, and a real bag and body.
fn owner_state() -> OwnerState {
    let mut atlas = hamlet(2);
    for _ in 0..600 {
        atlas
            .step(&[RegionIntent::Gather, RegionIntent::Move([75, 0, 0])])
            .unwrap();
    }
    let sim = atlas.region([0, 0]).unwrap();
    let state = OwnerState {
        slot: 0,
        body: sim.actor_body(0).unwrap(),
        seq: u32::MAX - 1,
        remaining: 599,
        region: Some(HOME),
        inventory: sim.inventory(0).unwrap().clone(),
        expedition: atlas.expedition_pack(0),
        skills: *sim.skills(0).unwrap(),
        disciplines: sim.disciplines(0).cloned().unwrap_or_default(),
        boosts: sim.boosts(0).unwrap(),
        commissions: vec![sim.commission(0), None, sim.commission(1)],
        material: ItemKind::Clay,
        work_ticks: [180, 240],
        met: vec![0, 1, 300],
        task: Some((elnath_sim::Task::Craft(ItemKind::Pot), 17)),
        rejected: Some(Rejection {
            seq: 4,
            tick: 1 << 33,
            reason: "Inventory full".into(),
        }),
        mastery: sim.owner_mastery(0).unwrap(),
        board: sim.region_board(),
        world_id: WORLD,
        world_generation: 1 << 40,
        plot_sites: sim.plot_site_views(),
        help: None,
    };
    assert!(!state.inventory.items().is_empty());
    state
}

fn help_lines() -> [HelpLine; 7] {
    [
        HelpLine::Favours(3),
        HelpLine::Offer(Commission {
            kind: ItemKind::Blade,
            minimum_quality: 40,
        }),
        HelpLine::NewsCraft {
            witness: 4,
            maker: 1,
            quality: 77,
        },
        HelpLine::NewsHelp(1),
        HelpLine::NewsStorm(2),
        HelpLine::NewsSupplies(3),
        HelpLine::NewsSpace(300),
    ]
}

fn revocations(tokens: u64) -> RevocationList {
    let mut list = RevocationList::default();
    for n in 0..tokens {
        list.revoke_exact(&issued(n)).unwrap();
    }
    for n in 0..64 {
        list.set_client_cutoff(1_000 + n * 7, NOW - n).unwrap();
        list.set_seat_cutoff(200 + n as u16, NOW + n).unwrap();
    }
    list
}

const NOW: u64 = 1_800_000_000;
fn issued(n: u64) -> SeatToken {
    SeatToken::issue(&SEATS, Some((n % 200) as u16), n, NOW, 3_600).unwrap()
}

fn delivery(n: u64) -> Delivery {
    let (carrier, other) = match n % 2 {
        0 => (Actor::A, Actor::B),
        _ => (Actor::B, Actor::A),
    };
    Delivery {
        command: Command {
            actor: carrier,
            id: n,
            action: Intent::DeliverAt(n),
        },
        crate_id: n,
        receipt: Receipt {
            carrier,
            maker: [None, Some(carrier), Some(other)][(n % 3) as usize],
            tick: 60 * n,
        },
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("elnath-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn message_bytes_are_pinned() {
    assert_eq!(PROTOCOL_ID, 0x454C_4E41_5448_000F);
    let mut submits = Vec::new();
    for (i, intent) in intents().into_iter().enumerate() {
        let submit = Submit {
            seq: 1u32.wrapping_shl((3 * i) as u32),
            intent,
            ticks: 20 * i as u16,
        };
        let bytes = wire(&submit);
        assert_eq!(postcard::from_bytes::<Submit>(&bytes).unwrap(), submit);
        submits.extend(bytes);
    }
    let mut world = Vec::new();
    let atlas = hamlet(1);
    let stamp = ZoneStamp {
        bridge: atlas.bridge(),
        tick: 1 << 20,
        digest: atlas.digest().unwrap(),
        rules_digest: atlas.rules_digest(),
        world_id: WORLD,
        world_generation: 1 << 40,
    };
    world.extend(wire(&stamp));
    world.extend(wire(&Pose(PositionMm([-1, 900, 127_999]), [-3, 70_000])));
    world.extend(wire(&(Who::Actor(255), Who::Resident(300))));
    let mut state = owner_state();
    let mut owner = wire(&state);
    for line in help_lines() {
        state.help = Some(HelpReply { resident: 2, line });
        let bytes = wire(&state);
        assert_eq!(postcard::from_bytes::<OwnerState>(&bytes).unwrap(), state);
        owner.extend(bytes);
    }
    let pins = [&submits, &world, &owner].map(|bytes| (bytes.len(), hash(bytes)));
    assert_eq!(pins, MESSAGES.map(|(len, hash)| (len, hash.to_string())));

    // Positional postcard never omits Disciplines, Item purity, or CraftStamp.
    let reg = elnath_core::RulesRegistry::builtin();
    let mut populated = owner_state();
    populated
        .disciplines
        .practise(elnath_core::DISCIPLINE_HAIRSTYLING, 9, reg)
        .unwrap();
    let stamp = elnath_core::CraftStamp::new(
        elnath_core::RECIPE_BLADE,
        elnath_core::DISCIPLINE_SMITHING,
        reg,
    );
    let mut bag = elnath_core::Inventory::default();
    bag.add(elnath_core::Item::raw_with_purity(ItemKind::Ore, 77))
        .unwrap();
    bag.add(elnath_core::Item::crafted_stamped(
        ItemKind::Blade,
        elnath_core::Maker::Actor(0),
        120,
        2,
        1,
        88,
        stamp,
    ))
    .unwrap();
    populated.inventory = bag;
    let pop_bytes = wire(&populated);
    assert_eq!(
        postcard::from_bytes::<OwnerState>(&pop_bytes).unwrap(),
        populated
    );
    let crafter = elnath_sim::Crafter::default();
    let crafter_bytes = wire(&crafter);
    assert_eq!(
        postcard::from_bytes::<elnath_sim::Crafter>(&crafter_bytes).unwrap(),
        crafter
    );
}

#[test]
fn token_and_revocation_bytes_are_pinned() {
    let tokens: Vec<u8> = (0..64)
        .flat_map(|n| {
            let token = issued(n * 0x0101_0101);
            assert_eq!(SeatToken::from_hex(&token.to_hex()), Ok(token));
            [&token.user_data()[..], &token.fingerprint()].concat()
        })
        .collect();
    let list = revocations(300);
    let text = list.encode();
    assert!(RevocationList::decode(text.as_bytes()).unwrap() == list);
    let pins = [tokens.as_slice(), text.as_bytes()].map(|bytes| (bytes.len(), hash(bytes)));
    assert_eq!(pins, TOKENS.map(|(len, hash)| (len, hash.to_string())));
}

/// Every revision of the file, written by one handle and by two that alternate.
#[test]
fn store_file_bytes_are_pinned_after_every_commit() {
    let dir = Dir::new("net-perf-store");
    let mut images = Vec::new();
    for name in ["one", "two"] {
        let path = dir.0.join(name);
        let stores = [(); 2].map(|()| FileTransactionalStore::open(&path).unwrap());
        let mut all = blake3::Hasher::new();
        for n in 1..=24 {
            let store = &stores[if name == "two" { n as usize % 2 } else { 0 }];
            let item = delivery(n);
            assert_eq!(store.commit(item).unwrap(), item.receipt);
            assert_eq!(store.commit(item).unwrap(), item.receipt);
            if n % 5 == 0 {
                store.reverse(n).unwrap();
            }
            all.update(&fs::read(&path).unwrap());
        }
        let len = fs::read(&path).unwrap().len();
        images.push((len, all.finalize().to_hex().to_string()));
    }
    let pin = (STORE.0, STORE.1.to_string());
    assert_eq!(images, [pin.clone(), pin]);
}

struct Net {
    server: App,
    clients: Vec<App>,
}

impl Net {
    fn new(atlas: Atlas, players: usize) -> Self {
        let mut server = manual(server(atlas, KEY, SEATS, None));
        let clients = (0..players)
            .map(|slot| {
                let mut app = manual(client());
                join_local(&mut app, &mut server, token(slot as u64 + 1, 1)).unwrap();
                app
            })
            .collect();
        Self { server, clients }
    }

    fn clients(&mut self, frame: usize) {
        for (slot, client) in self.clients.iter_mut().enumerate() {
            if (frame + 3 * slot).is_multiple_of(HOLD) {
                submit(client, script(slot, frame / HOLD), HOLD as u16 - 2);
            }
            client.update();
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource()
    }
}

const HOLD: usize = 20;

/// Mostly walking, with work, talk and a few refusals.
fn script(slot: usize, turn: usize) -> RegionIntent {
    use RegionIntent::*;
    let back = if turn.is_multiple_of(2) { 1 } else { -1 };
    match (slot + turn) % 8 {
        0 => Gather,
        1 => Move([75 * back, 0, 0]),
        2 => Craft(ItemKind::Pot),
        3 => Move([0, 0, 75 * back]),
        4 => Help(NPC),
        5 => Move([53 * back, 0, 53]),
        6 => Dodge([back, 0]),
        _ => Move([53, 0, -53 * back]),
    }
}

/// What every client saw on every frame, then both files the server saved.
/// The one test here that runs Lightyear.
#[test]
fn replicated_state_and_saved_files_are_pinned() {
    const PLAYERS: usize = 4;
    let dir = Dir::new("net-perf-zone");
    let mut pins = Vec::new();
    for (name, frames) in [("hamlet", 400), ("generated", 240)] {
        let save = dir.0.join(name);
        let atlas = match name {
            "hamlet" => {
                // `load_zone` only creates generated worlds, so serve this one
                // without a save.
                hamlet(PLAYERS)
            }
            // As `load_zone` would create it, but without the living world that
            // it turns on, so the saved files stay those of `living_rev` 0.
            _ => Atlas::new(8, PLAYERS, elnath_worldgen::generate).unwrap(),
        };
        let mut net = Net::new(atlas, PLAYERS);
        if name == "generated" {
            let (_, saved) = load_zone(&save, 8, PLAYERS).unwrap();
            enable_zone_saves(&mut net.server, saved);
        }
        let (mut seen, mut states) = (blake3::Hasher::new(), 0);
        let mut last = vec![None; PLAYERS];
        for frame in 0..frames {
            net.clients(frame);
            net.server.update();
            for (client, last) in net.clients.iter_mut().zip(&mut last) {
                let mut view = ZoneView::read(client);
                // Every world draws its own id, so the pins hash it as zeros.
                let world = net.server.world().resource::<ZoneServer>().world_id();
                if let Some(stamp) = &mut view.stamp {
                    assert_eq!(std::mem::take(&mut stamp.world_id), world);
                }
                if let Some(owner) = &mut view.owner {
                    assert_eq!(std::mem::take(&mut owner.world_id), world);
                }
                if view.owner != *last {
                    states += 1;
                    last.clone_from(&view.owner);
                }
                seen.update(&serde_json::to_vec(&view.owner).unwrap());
                seen.update(view.digest().unwrap().as_bytes());
            }
        }
        let zone = net.zone();
        assert_eq!((zone.fault(), zone.refused()), (None, 0));
        assert!((0..PLAYERS).all(|slot| zone.connected(slot)));
        let bodies: Vec<_> = (0..PLAYERS).map(|slot| zone.visible_to(slot)).collect();
        assert!(zone.frames().exits().is_empty());
        let runs = &zone.frames()[..];
        seen.update(format!("{bodies:?}{runs:?}").as_bytes());
        pins.push((states, seen.finalize().to_hex().to_string()));
        if name == "generated" {
            net.server.world_mut().write_message(AppExit::Success);
            net.server.update();
            for path in [&save, &seat_file(&save)] {
                let mut bytes = fs::read(path).unwrap();
                if *path == seat_file(&save) {
                    // The seal covers the id, so both are pinned as zeros.
                    let text = String::from_utf8(bytes).unwrap();
                    let world = net.zone().world_id().to_string();
                    assert_eq!(text.matches(&world).count(), 1);
                    bytes = text.replace(&world, &"0".repeat(world.len())).into_bytes();
                    bytes[2..66].fill(b'0');
                }
                pins.push((bytes.len(), hash(&bytes)));
            }
            assert!(remove_zone_save(&save));
        }
    }
    assert_eq!(
        pins,
        ZONES
            .map(|(count, hash)| (count, hash.to_string()))
            .to_vec()
    );
}

/// Bytes and BLAKE3 of `Submit`, then `ZoneStamp`, `Pose` and `Who`, then `OwnerState`.
/// `Submit` reflects S0's +4 B additions to stubbed `CraftAction`/`AdvanceClass`/`SetFocus`
/// ahead of `N0`'s `PROTOCOL_ID` bump. Protocol 12 added `mastery` (with 1B preview/progress/window
/// fields) and `board` (with 2C `PlotsView::owners`) to `OwnerState` only. Protocol 13 added
/// `world_id` (16 B) and `world_generation` (6 B here) to `ZoneStamp` and `OwnerState`, so only
/// the `Submit` pin is unchanged from Protocol 11. Protocol 15 added the harvest pressure
/// (3 B here) and four plot sites (29 B here) to `OwnerState` only.
const MESSAGES: [(usize, &str); 3] = [
    (
        147,
        "3e454e1a4e97998637d10f538b46cba3e745c0a555fc834080a136cf0429e892",
    ),
    (
        142,
        "9cf4f04a166bc0a4fe7b3fddd2cf27315cc7a2e9043fb433a451dfa959e57118",
    ),
    (
        1592,
        "da5919af4b92f6d4397a8f85dc8085246bb241114bf5f675e6acef463e81db48",
    ),
];
/// Token user data with fingerprints, then a revocation file (Protocol 15). The
/// signed bytes hold the protocol, so every fingerprint moves with it.
const TOKENS: [(usize, &str); 2] = [
    (
        18432,
        "02008442d8c453f01238e8ecfe58e689bcf9dde95d74c739310b7982b32c5821",
    ),
    (
        27374,
        "0f4cccada80eeeca93fdba63a15cd61bfc582c46bf05cadb897b0354e99c5a3a",
    ),
];
/// Final file length, and the BLAKE3 of every revision in order.
const STORE: (usize, &str) = (
    7970,
    "2116ec2135a395af9697ef2b1aa97a2eddef1793b826d9b1291ebe0f205ef112",
);
/// Owner states received and everything the clients saw, for each zone. Then the
/// atlas and seat number files of the generated one. Protocol 13 changed the first
/// two, which hash the owner state and the stamp, and seat file schema 2 the last.
/// The 20-tick dodges of Protocol 14 moved the players, so all four changed. The
/// harvest pressure and plot sites of Protocol 15 changed only the two hashes that
/// cover the owner state. Saving the owners of named seats added 16 B for each of
/// the four seats to the last. The atlas file keeps its Protocol 10 format.
const ZONES: [(usize, &str); 4] = [
    (
        902,
        "55f4ccc21a5322ca22fba126a397974c46768f5e6c1ca2af597350d46078f9e1",
    ),
    (
        527,
        "e6f61cf00da85e1314c71df6a9933b0fe1aef6667ae0cdfe9ac9539b63146e1c",
    ),
    (
        3980,
        "a832b9b6f26562335b99cc41ff4681a9bccf77b45efa7d4eac6a859c27306b77",
    ),
    (
        604,
        "8b5bc599b782846455faf7ff1c8cf22a415a893b292be84908a0af0516168da6",
    ),
];

#[derive(Default)]
struct Samples {
    us: Vec<f64>,
    allocs: u64,
    bytes: u64,
}

impl Samples {
    /// Time and count `run`, called once, as `calls` equal operations. What it
    /// returns is dropped after the clock stops.
    fn take<T>(&mut self, calls: usize, run: impl FnOnce() -> T) -> T {
        let before = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
        let start = Instant::now();
        let value = black_box(run());
        let elapsed = start.elapsed();
        self.allocs += ALLOCS.load(Relaxed) - before.0;
        self.bytes += BYTES.load(Relaxed) - before.1;
        self.us.push(elapsed.as_secs_f64() * 1e6 / calls as f64);
        value
    }

    fn print(&self, name: &str, calls: usize) {
        let mut us = self.us.clone();
        us.sort_by(f64::total_cmp);
        let n = us.len();
        let total = (n * calls) as f64;
        println!(
            "| {name} | {:.3} | {:.3} | {:.2} | {:.1} |",
            us[n.div_ceil(2) - 1],
            us[(95 * n).div_ceil(100) - 1],
            self.allocs as f64 / total,
            self.bytes as f64 / total,
        );
    }
}

fn bench<T>(name: &str, samples: usize, calls: usize, mut run: impl FnMut() -> T) {
    for _ in 0..samples / 10 + 1 {
        black_box(run());
    }
    let mut taken = Samples::default();
    taken.us.reserve(samples);
    for _ in 0..samples {
        taken.take(calls, || {
            for _ in 1..calls {
                black_box(run());
            }
            run()
        });
    }
    taken.print(name, calls);
}

fn codec<T: Serialize + DeserializeOwned>(name: &str, value: &T) {
    let mut buffer = [0; 4096];
    let bytes = wire(value);
    bench(
        &format!("encode {name} ({} B)", bytes.len()),
        2_000,
        64,
        || {
            postcard::to_slice(black_box(value), &mut buffer)
                .unwrap()
                .len()
        },
    );
    bench(
        &format!("decode {name} ({} B)", bytes.len()),
        2_000,
        64,
        || postcard::from_bytes::<T>(black_box(&bytes)).unwrap(),
    );
}

fn profile_zone(name: &str, players: usize, atlas: impl Fn() -> Atlas) {
    const WARMUP: usize = 90;
    const FRAMES: usize = 900;
    let mut net = Net::new(atlas(), players);
    for frame in 0..WARMUP {
        net.clients(frame);
        net.server.update();
    }
    assert!((0..players).all(|slot| net.zone().connected(slot)));
    let first = net.zone().atlas().tick();
    let [mut update, mut tick, mut links, mut idle] = [(); 4].map(|()| Samples::default());
    for frame in WARMUP..WARMUP + FRAMES {
        net.clients(frame);
        update.take(1, || net.server.update());
        // One more tick, without the transport work around it.
        tick.take(1, || net.server.world_mut().run_schedule(FixedUpdate));
    }
    let zone = net.zone();
    assert_eq!(zone.fault(), None);
    let residents: usize = (0..players).map(|p| zone.visible_to(p).len()).sum();
    // The same frames on a bare atlas: what the tick costs outside this crate.
    let mut bare = atlas();
    let (mut floor, mut own) = (Samples::default(), Samples::default());
    let ticks = zone
        .frames()
        .iter()
        .flat_map(|(ticks, inputs)| (0..*ticks).map(move |_| inputs));
    for inputs in ticks {
        // Only the ticks that `tick` timed, which are every second one.
        if bare.tick() >= first && (bare.tick() - first) % 2 == 1 {
            floor.take(1, || {
                bare.step(inputs).unwrap();
                bare.digest().unwrap()
            });
        } else {
            bare.step(inputs).unwrap();
            bare.digest().unwrap();
        }
    }
    assert_eq!(bare.digest().unwrap(), zone.atlas().digest().unwrap());
    assert_eq!(floor.us.len(), tick.us.len());
    own.us = tick.us.iter().zip(&floor.us).map(|(a, b)| a - b).collect();
    own.allocs = tick.allocs - floor.allocs;
    own.bytes = tick.bytes - floor.bytes;
    // Paused, the tick only compares and publishes a state that never changes.
    net.server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .pause(true);
    for _ in 0..FRAMES {
        for client in &mut net.clients {
            client.update();
        }
        net.server.update();
        links.take(1, || net.server.world_mut().run_schedule(Update));
        idle.take(1, || net.server.world_mut().run_schedule(FixedUpdate));
    }
    let name = format!("{name}, {players} seats, {residents} views");
    update.print(&format!("{name}: whole server update"), 1);
    tick.print(&format!("{name}: `ZoneServer` tick"), 1);
    floor.print(&format!("{name}: atlas step + digest alone"), 1);
    own.print(&format!("{name}: tick minus atlas"), 1);
    idle.print(&format!("{name}: publish unchanged state"), 1);
    links.print(&format!("{name}: `Update` schedule (links)"), 1);
}

#[test]
#[ignore = "release timing profile"]
fn profile_net() {
    println!("| Operation | p50 µs | p95 µs | Allocs/op | Bytes/op |");
    println!("|---|---|---|---|---|");
    profile_zone("hamlet", 4, || hamlet(4));
    profile_zone("generated", 16, || load_atlas(None, 8, 16).unwrap());

    let atlas = hamlet(1);
    codec(
        "Submit",
        &Submit {
            seq: 70_000,
            intent: RegionIntent::Move([75, 0, -75]),
            ticks: 20,
        },
    );
    codec("Pose", &Pose(PositionMm([64_000, 900, 64_000]), [1, -1]));
    codec(
        "ZoneStamp",
        &ZoneStamp {
            bridge: atlas.bridge(),
            tick: 100_000,
            digest: atlas.digest().unwrap(),
            rules_digest: atlas.rules_digest(),
            world_id: WORLD,
            world_generation: 1 << 40,
        },
    );
    codec("OwnerState", &owner_state());

    let mut ring = SeatKeyRing::new([1; 32]);
    ring.rotate([2; 32], true);
    ring.rotate(SEATS, true);
    let token = issued(5);
    let data = token.user_data();
    bench("token parse + verify, 1 key", 2_000, 64, || {
        let token = SeatToken::from_user_data(black_box(&data)).unwrap();
        token.verify(&SEATS, 5, NOW).unwrap()
    });
    bench("token parse + verify, 3 keys", 2_000, 64, || {
        let token = SeatToken::from_user_data(black_box(&data)).unwrap();
        ring.verify(&token, 5, NOW).unwrap()
    });
    let cutoffs = revocations(0);
    // Full: 3968 exact tokens and 128 cutoffs.
    let full = revocations(MAX_REVOCATION_ENTRIES as u64 - 128);
    assert_eq!(full.len(), MAX_REVOCATION_ENTRIES);
    let outsider = issued(1 << 40);
    for (name, list) in [("128 cutoffs", &cutoffs), ("4096 entries", &full)] {
        bench(&format!("revocation check, {name}"), 2_000, 64, || {
            black_box(list).check_token(black_box(&outsider)).unwrap()
        });
    }
    let text = full.encode();
    bench("revocation list encode, 4096", 200, 1, || full.encode());
    bench("revocation list decode, 4096", 200, 1, || {
        RevocationList::decode(black_box(text.as_bytes())).unwrap()
    });
    let mut merged = full.clone();
    bench("revocation list merge, 4096 unchanged", 200, 1, || {
        merged.merge(black_box(&full)).unwrap()
    });

    let dir = Dir::new("net-perf-profile");
    for prior in [60, 600] {
        let path = dir.0.join(prior.to_string());
        let store = FileTransactionalStore::open(&path).unwrap();
        for n in 1..=prior {
            store.commit(delivery(n)).unwrap();
        }
        let mut next = prior;
        bench(&format!("store commit after {prior}+"), 60, 1, || {
            next += 1;
            store.commit(delivery(next)).unwrap()
        });
        bench(
            &format!("store repeated commit after {prior}+"),
            60,
            1,
            || store.commit(delivery(1)).unwrap(),
        );
        bench(&format!("store snapshot after {prior}+"), 60, 1, || {
            store.snapshot().unwrap()
        });
    }
}
