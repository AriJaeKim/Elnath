# Elnath systems

Scope: which crate owns what, where the boundaries are, and which open-source crates are integrated and why.
Call paths and line numbers are in `docs/ARCHITECTURE_MAP.md`. Feature status is in `docs/FEATURE_CATALOG.md`.

## Crate ownership

| Crate | Kind | Owns | Must not contain |
|---|---|---|---|
| `elnath_core` | library | Presentation-only `CharacterProfile`, wire types (`Command`, `Intent`, `Outcome`, `Actor`), `digest` (BLAKE3 over canonical JSON), `ValleyMap` and its validation, the region schema (`Region`, `Settlement`, `Building`, `Resident`, `Npc`), `WorldBundle`, and items, recipes, maker history, inventories and skills (`craft.rs`: `Item`, `ItemKind`, `CraftedProvenance`, `Inventory`, `Skills`) | Bevy, physics, file or network I/O, generation |
| `elnath_sim` | library and binary `elnath` | Expedition rules (`Game`, `Valley`, `Player`), the fixed-tick schedule, the save journal, the terminal front end, the world clock and weather (`clock.rs`), resident decisions, bonds and memories (`routine.rs`), directed standing and hearsay (`social.rs`), settlement events (`events.rs`), the continuous region simulation and its checkpoints (`simulation.rs`), the multi-region world, its dormant regions and its delta save (`atlas.rs`), capsule movement on terrain and against buildings (`terrain.rs`), building footprints, standing places and routing (`obstacle.rs`), each actor's inventory, skills and task in progress (`craft.rs`) | Rendering, windowing, terrain generation |
| `elnath_worldgen` | library and binary `elnath_worldgen` | Region generation: heights, erosion, water, biome weights, scatter, settlement grading, lots, roads, plaza and seeded residents | Game rules, rendering, save files |
| `elnath_net` | library and binary `elnath_server` | One authoritative zone: the Lightyear protocol (`Who`, `Pose`, `ZoneStamp`, `Submit`, `OwnerState`), the headless server app that steps one `Atlas` (`server.rs`), seats, issued seat tokens and their verification (`token.rs`), area-of-interest cells, the applied-frame journal and its replay, the headless client app (`client.rs`), movement prediction, remote interpolation, tick and link measurements, and shared atlas file I/O (`persistence.rs`) | Game rules, a second simulation on the client, rendering, windows, device input |
| `elnath_client` | binary | Desktop client: window, terrain mesh, scenery, avatars, HUD, walking and camera input, smoke capture | Game rules, generation logic, file encoding |

Dependency direction, from the crate manifests:

```text
elnath_client → elnath_worldgen → elnath_core
elnath_client → elnath_net (connected mode and shared atlas files)
elnath_client → elnath_core
elnath_client → elnath_sim (Atlas, Simulation, RegionIntent, Task, WorldClock)
elnath_sim    → elnath_core
elnath_sim    → elnath_worldgen (dev-dependency, tests only)
elnath_net    → elnath_sim (Atlas, Simulation, RegionIntent, Task)
elnath_net    → elnath_worldgen (new and restored atlases)
elnath_net    → elnath_core
```

`elnath_sim` does not depend on `elnath_worldgen` in a normal build, and `elnath_worldgen` never depends on `elnath_sim`. The dev-dependency exists for `crates/elnath_sim/tests/worldgen_sim.rs`, which feeds a generated bundle to `Simulation`. The solo client steps its atlas through `RegionJournal`. Terminal saves remain separate.

`Cargo.toml` `default-members` are `elnath_core`, `elnath_sim` and `elnath_worldgen`. A bare `cargo build` or `cargo test` skips `elnath_client` and `elnath_net`. `elnath_net` is headless and runs in CI by name. The desktop binary links its client API.

## Implementation boundaries

`docs/ARCHITECTURE_MAP.md` holds `file:line` for every function named here.

| Boundary | Rule in the code | Where |
|---|---|---|
| Commands | All flooded-road state changes go through `Game::submit` with a `Command` from `elnath_core`. `Game::apply` is private. | `crates/elnath_sim/src/lib.rs` |
| Time | State advances only when `Game::advance` runs the `FixedUpdate` schedule (`step`), or when `Simulation::step` is called. One `Simulation::step` is one 60 Hz region tick (`TICKS_PER_SECOND`). One flooded-road tick is 30 Hz (`EXPEDITION_TICKS_PER_SECOND`), `Valley::clock` converts it to seconds for the shared clock and `region_tick` doubles it for the potter's routine. No wall clock is read. | `lib.rs`, `simulation.rs` |
| World clock | `WorldClock::at(seed, tick)` is a pure function. Day, time of day and weather are never advanced incrementally, so two front ends at the same tick and seed agree. The flooded road uses seed 42. A region uses `region.id.seed`. | `clock.rs`, `Valley::clock`, `Simulation::clock` |
| Resident decisions | `Routine::decide_amid` is the only place a goal is chosen. It runs once per simulation second (every 60th region tick) and reads needs, supplies, traits, memories, bonds, the clock and the settlement's current event. `Simulation` calls it for every resident. `Game` (the potter) calls `Routine::decide`, which passes no event. | `routine.rs` |
| Standing and hearsay | Trust, reputation and boundaries are stored per direction: on `Bond` for a neighbour, on `Relationship` for a player. No function writes both sides from one value. A resident's knowledge of an event is an own `Episode` or a `HeardFrom`; `Simulation::step` passes news only between plaza partners that second, collects every offer before any is heard (one hop per second), and nothing reads another resident's memories otherwise. `Routine::remember` and `Routine::hear` are the only callers of `Routine::regard`, which is the only writer of reputation after the first meeting; `Routine::acquaint` sets it once from hearsay. | `social.rs`, `routine.rs`, `simulation.rs` |
| Settlement events | `LocalEvents` is one value per `Simulation`, advanced once per simulation second from the clock and the residents' summed firsthand trust, before residents decide. It is state, not a schedule: nothing names a day or a quest. `Simulation::step` and `Simulation::fast_forward` are the only callers of `advance`; `relieve` is called from the shared `decide` function and from gifts in `step`. Not present in `Game`. | `events.rs`, `simulation.rs` |
| Resident identity | `Simulation` copies each `elnath_core::Resident` from the bundle and never edits it. `Simulation::new` rejects a plaza centre or lot base outside the terrain before any offset is added to it. `Simulation::restore` rejects a checkpoint whose profile, home or workplace differs from the bundle. | `simulation.rs` |
| Buildings | `Terrain::new` is the only place building colliders are made: one static cuboid per `Building`, from 1 m below `base` to `base` + `size_mm` height. `Obstacles` holds the same footprints in integer millimetres. Standing places come from `Obstacles::clear_of` and routes from `Obstacles::waypoint`, so residents never aim inside a wall. The downward ground probe ignores a building unless the body overhangs its footprint. `Simulation::new` rejects a lot outside the terrain or a building wider than the terrain. | `terrain.rs`, `obstacle.rs`, `simulation.rs` |
| Items and skills | `elnath_core` owns the data and its rules: recipes, quality from level, inventory capacity, validity of maker history. `Simulation::step` is the only place they change: `Gather`, `Craft`, `UseItem` and `Gift` are validated with the rest of the frame before anything mutates, then `Crafter::work` advances one task per actor. A gift moves the item into `Routine::receive`. A matching order also calls `Routine::fill` for the daily reward and stamped episode. `maker_id` is an actor slot, so it means the same player only while slots do. | `crates/elnath_core/src/craft.rs`, `crates/elnath_sim/src/craft.rs`, `simulation.rs`, `routine.rs` |
| Zone authority | `ZoneServer` owns the zone Atlas. `ZoneServer::step` calls `Atlas::step`, once per 60 Hz fixed tick, with one intent per seat. Clients hold no simulation: they send `Submit { seq, intent, ticks }` and read replicated components. Each slot is checked alone with `Simulation::check` first, so one client's refused intent idles that slot and cannot fail the frame for the others. Every applied frame is appended to `Frames` (run-length encoded) and `replay` rebuilds the same digest from it. Lightyear ticks, link state and real time never enter the simulation. | `crates/elnath_net/src/server.rs`, `client.rs`, `lib.rs` |
| Seat admission | `ZoneServer::admit` is the only place a link gets a seat. It reads a `SeatToken` from the netcode user data and checks, in order, the BLAKE3 keyed MAC over a domain tag and all fields, the protocol, the client id against the netcode id, and the issue and expiry times with a 60 s issuer lead. A seat token names one seat, or none for the first seat no peer has held since startup. A seat held by a connected link is never reassigned. A refused link is marked `Seated` without `ReplicationSender`, body or owner state, and its submissions are never read. Admission reads the wall clock and never touches the Atlas or `Frames`. The seat key is separate from the netcode key. | `crates/elnath_net/src/token.rs`, `server.rs` |
| ECS state | `Game` wraps a `bevy_app::App`. Resources `Map`, `Valley` and `Travel` hold flooded-road state. `Simulation` is a plain struct with no ECS world. | `lib.rs`, `simulation.rs` |
| Saves | `Journal` is the only type that touches the flooded-road save file. It appends one row per command, replays on open and compares a digest per row. Limits: 2048 commands, 512 KiB, one process per file. The clock and the potter's routine are derived on replay and are not in the file. | `journal.rs` |
| Region checkpoints | `Simulation::save` returns bytes; the caller stores them. `Simulation::restore` checks the digest, schema 5, the region hash, the clock against `WorldClock::at`, every bond and memory against the population, every need against `NEED_CAP`, and every body against the terrain: inside the walls, within terminal speed, outside every building, and resting on the surface with no vertical speed if it claims to be grounded. It also checks one crafter per actor, every inventory and gift memory against the actor count and the tick, and task progress against the task. An unfinished gather needs an open slot. An unfinished craft needs a recipe and both ingredients. `Terrain::valid_height` rejects even airborne bodies more than 150 mm below support. These checks also apply to actors admitted from an Atlas save. It checks trust, reputation and boundaries against their caps, hearsay against the population, the tick and `noteworthy`, and `LocalEvents` against the clock. Schema 4 (no standing, hearsay or events) and older are rejected with no migration. It is not behind `Journal`. | `simulation.rs` |
| World atlas | `Atlas` owns every `Simulation` of one seed, keyed by region `[x, z]`, and one world tick. `Atlas::step` is its only caller of `Simulation::step`: it checks every present actor's intent with `Simulation::check` before any region moves, steps only occupied regions, then moves actors over borders. `Atlas::new` checks the shared one-million-actor limit before allocating slots. An actor slot means the same player in every region. The actor's body, inventory, skills and task live in the region they stand in; in every other loaded region that slot is parked at the spawn point with an empty `Crafter`, so a region's state never depends on where an absent actor went. `Atlas` takes terrain from a caller-supplied `source` function and rejects a bundle whose `RegionId` is not the one asked for, so `elnath_sim` still has no normal dependency on `elnath_worldgen`. | `atlas.rs`, `simulation.rs` |
| Dormant regions | A region with no actor is not stepped. It keeps the tick it stopped at. `Simulation::fast_forward` is the only catch-up path and runs only when an actor arrives, from `Atlas::cross`. It shares `decide` and `converse` with `step`, so the once-a-second rules exist once. A dormant region is either a loaded `Simulation` or a `RegionDelta`; `Atlas::digest` and `Atlas::save` read the delta in both cases, so which form is in memory never changes a digest. | `atlas.rs`, `simulation.rs` |
| Atlas saves | `Atlas::save` returns bytes; the caller stores them. The save is schema 1 (`ATLAS_SCHEMA`): seed, tick, actors and one `RegionDelta` per simulated region in coordinate order. It never holds a heightfield, water, biome weight, scatter site, building or resident profile. Each delta carries its bundle's BLAKE3 digest, and `Simulation::rebuild` refuses terrain with another digest, so a changed generator cannot put saved residents on different ground. `Atlas::restore` checks the save digest, the schema and region order, rebuilds each occupied region through the same checks as `Simulation::restore`, and requires it to be at the world tick. `Simulation::save` and checkpoint schema 5 are unchanged. | `atlas.rs`, `simulation.rs` |
| Content | `content/valley.json` is compiled into the sim and validated by `ValleyMap::parse` at `Game::new`. | `lib.rs`, `crates/elnath_core/src/lib.rs` |
| Generation | `generate(RegionId)` is the only entry that builds a bundle. Output is a `WorldBundle` carrying its own digest. Same ID gives the same bundle. | `crates/elnath_worldgen/src/lib.rs` |
| Region display | `stream` runs after startup setup, each solo fixed step or a connected snapshot, before online avatar sync. A new region ID replaces the `Valley` height map, houses and all `RegionVisual` entities including grass, scenery, light and residents. The player, camera and HUD persist. Solo motion starts afresh at arrival. Connected arrivals rebuild Prediction from the new terrain and owner body and clear RemotePoses before sampling inputs. | `crates/elnath_client/src/main.rs`, `live.rs`, `online.rs`, `hud.rs`, `scenery.rs`, `garden.rs` |
| Region visibility | Protocol 5 pairs each local pose with region coordinates. Lightyear rooms use (region, 8 m cell). Only active regions publish residents. A client ignores poses outside the owner's region while the two channels converge. Every client receives the whole atlas digest. | `crates/elnath_net/src/lib.rs`, `server.rs`, `client.rs` |
| Atlas files | `load_atlas` restores with the same generator or creates a world for a missing path. `enable_saves` writes a synced sibling file then renames it on startup, every 300 simulation ticks and on exit. One writer per path. Server seats retain actor state by index. Seat tokens name that index, so the same token returns a player to the same saved actor after a restart. Peer IDs and tokens are not saved. Replay uses the initial atlas and the session's applied frames. | `crates/elnath_net/src/persistence.rs`, `bin/elnath_server.rs`, `crates/elnath_client/src/main.rs` |
| Avatar appearance | `CharacterProfile` v1 holds body weights, sRGB tints, layers and spring multipliers. The client owns edits in `Studio`. The K panel takes U for row navigation while open, so no dose is consumed. `setup` and `sync_avatars` use `DressingRoom::dress`. After VRM initialization, `fitting::fit` reads the local player profile or derives a resident profile from the home lot. Only visual roots scale. No appearance data enters region generation, journals, save schemas or network messages. | `crates/elnath_core/src/character.rs`, `crates/elnath_client/src/customizer.rs`, `avatar.rs`, `fitting.rs` |
| Wardrobe and motion | Reuse the MIT traveler generator, Silk and pinned VRM importer. Silk deforms the base and outlines together. Local rigs use named morphs and per-instance Silk or MToon materials. Springs scale from authored values and drag caps at 1. The optional external player layer has its own skeleton. The overlay path is skipped by Serde and rejected in JSON. No tissue solver, automatic garment fitting or fallback mesh customization. | [Rig conventions](../assets/avatars/README.md#local-vrm-conventions), `silk.wesl`, `tools/generate_traveler.py` |
| Hidden visual QA | `--qa-suite DIR` uses Vulkan and the solo journal. `smoke::gather` supplies two holds, `qa::stage_shot` advances by one fixed step per frame after avatar loading and freezes time at tick 180. It sets the camera after `follow` and rotates the sun. Before VRM expression resolution, `qa::hold_eyes_open` clears only the bundled blink override. The suite rejects a closed pose, saved worlds and network connections. `scenery::lighting` uses the preset on a copy of the clock. The journal, saves and network protocol have no capture state. | `crates/elnath_client/src/qa.rs`, `smoke.rs`, `scenery.rs` |
| Connected desktop | `online::join` sends `--token`, or an open token signed with the public loopback seat key, and waits for a seat, region ID, tick and pose before setup. `receive` updates a snapshot. `send` submits the same control intents to Lightyear. `sync_avatars` tracks the owner by slot and spawns or removes other VRMs by replicated identity. Only the server steps and journals the zone. | `crates/elnath_client/src/online.rs`, `crates/elnath_net/src/bin/elnath_server.rs` |
| Solo client | Startup creates or restores an atlas. `RegionJournal::sim` reads the region of actor 0. `sample` buffers input, `advance` submits one accepted intent per fixed tick and `interpolate` displays the resulting poses. Rejected actions become idle ticks. `workshop` uses wall distance and the R selection to choose a recipe, and `newest_craft` skips raw items. The simulation validates both. | `crates/elnath_client/src/main.rs`, `live.rs` |
| Terminal | `elnath` reads stdin and writes stdout. It holds no rules beyond confirmation prompts and fixed NPC lines. | `crates/elnath_sim/src/main.rs` |

### Living simulation constants

| Constant | Value | Where |
|---|---|---|
| Region tick rate | 60 Hz | `TICKS_PER_SECOND` |
| Flooded-road tick rate | 30 Hz | `EXPEDITION_TICKS_PER_SECOND` |
| Day length | 240 s, 14,400 region ticks | `DAY_SECONDS` |
| Weather period | 30 s, severity moves at most one step | `WEATHER_PERIOD_SECONDS` |
| Need cap | 12 per goal, checked on restore | `NEED_CAP` |
| Activity length | 5 s at the destination | `ACTIVITY_SECONDS` |
| Friendship | 10 s together at the plaza | `FRIEND_SECONDS` |
| Bonds per resident | 16 | `MAX_BONDS` |
| Memories per resident | newest 32 | `MAX_EPISODES` |
| Walking speed | 2,250 mm/s, strides of 37 or 38 mm per tick | `WALK_MM_PER_SECOND`, `stride_mm` |
| Grounded tolerance on restore | 150 mm from the surface | `SUPPORT_TOLERANCE_MM` |
| Checkpoint schema | 5 | `CHECKPOINT_SCHEMA` |
| Atlas save schema | 1 | `ATLAS_SCHEMA` |
| Border crossing | within 400 mm of a region edge, arriving 400 mm inside the neighbour | `BORDER_REACH_MM` |
| Dormant regions kept in memory | 8, longest-empty reduced to a delta first | `DORMANT_LOADED_MAX` |
| Fast-forward step | 1 s (60 ticks) per resident decision, no physics | `Simulation::fast_forward` |
| Wall clearance for standing places and detour corners | 450 mm; a capsule touches at 310 mm | `CLEARANCE_MM` |
| Bench and gather plot | 1 m outside the workplace's +X wall, 2.5 m outside the home's +Z wall | `BENCH_GAP_MM`, `PLOT_GAP_MM` |
| Interaction and workshop reach | 2 m to a resident, 1.5 m to a workshop wall | `INTERACTION_REACH_MM`, `STATION_REACH_MM` |
| Gather and craft time | 60 ticks less 6 per athletics level for gathering, 120 ticks for crafting. A tonic or ration halves the corresponding duration for three completions | `GATHER_TICKS`, `CRAFT_TICKS` |
| Inventory | 16 items | `INVENTORY_SLOTS` |
| Skill levels | at 2, 5, 9, 14 and 20 points, cap 5; athletics earns a point per 25 m | `LEVEL_XP`, `ATHLETICS_MM_PER_XP` |
| Crafted quality | 30 + 14 per skill level, 100 at level 5 | `quality` |
| Maker tiers | Masterwork at level 3 and streak 3, Legendary at level 5 and streak 5. Only finishing a different recipe breaks the streak. | `CraftedProvenance::tier`, `MAX_STREAK` |
| Daily orders | Smith wants a Q44 blade, potter a Q58 pot. Farmers want Q30 rations on even days and Q30 tonics on odd days or during shortages. | `Routine::commission` |
| Commission bonus | 2 trust, 2 reputation, 1 practice in the recipe skill. First matching gift in actor slot order wins. | `Routine::fill`, `esteem`, `Crafter::commission_xp` |
| Trust from a gift | 1 raw, 1 + quality / 25 crafted | `QUALITY_PER_TRUST` |
| Trust and reputation caps | trust 0 to 100, reputation -20 to 20 | `MAX_TRUST`, `MAX_REPUTATION` |
| Neighbour trust | 1 per 5 s together, 1 per piece of news heard | `TRUST_SECONDS` |
| Confiding | at trust 2 | `CONFIDE_TRUST` |
| Asking a player for space | after 3 greetings while attending, until the next day | `PATIENCE_GREETINGS` |
| Hearsay | 16 per resident, 3 hops, told for 2 days, crafted gifts from quality 44 | `MAX_HEARSAY`, `MAX_HOPS`, `GOSSIP_DAYS`, `NOTEWORTHY_QUALITY` |
| Supply shortage | after a 10 s storm, 2 supplies per resident, lapses after 240 s, a gift meets 2 | `SHORTAGE_STORM_SECONDS`, `SHORTAGE_PER_RESIDENT`, `SHORTAGE_SECONDS`, `SHORTAGE_GIFT_RELIEF` |
| Dusk gathering | mean firsthand trust of 4 per resident | `GATHERING_MORALE` |
| Event scores and gift trust | Gather +24 in a shortage, Socialize +10 at a gathering; gift trust +2 in a shortage, +1 for crafted work at a gathering | `SHORTAGE_GATHER_SCORE`, `GATHERING_SOCIAL_SCORE`, `SHORTAGE_GIFT_TRUST`, `GATHERING_GIFT_TRUST` |

Reference decision: the scoring is a hand-written utility table over five goals. This follows the NPC row of the `OSS_LANDSCAPE.md` adoption matrix (individual state, sparse relationships, event memories, utility decisions). GOAP, behaviour trees and model-driven decisions stay deferred. No dependency was added. Neighborly was not read for this change.

Reference decision, Stage 6A: building collision reuses the Rapier query world already in `Terrain` (`bevy_rapier3d` 0.37.0, no new dependency). Routing is a hand-written corner detour over axis-aligned footprints in integer millimetres. A navmesh crate was not adopted: the only obstacles are boxes on a 12 m lot pitch, and integer routing keeps replay independent of float pathfinding. Revisit when scatter, water or interiors must be routed around. Items, maker history and skills are plain serde types in `elnath_core`; the `OSS_LANDSCAPE.md` adoption matrix has no crafting or inventory library row, and none was added.

Reference decision, Stage 7A: standing, hearsay and events extend the same hand-written model named in the NPC row of the `OSS_LANDSCAPE.md` adoption matrix (individual state, sparse relationships, event memories, utility decisions). Hearsay is a bounded list of attributed episodes per resident, not a shared fact store, so a resident cannot know what nobody told them. Events are two more terms in the utility table. No dependency was added and no reference project was read for this change.

Stage 9B uses the existing generator, Bevy schedules and Lightyear rooms from the OSS adoption matrix. The desktop draws one region at a time. The server keeps one writer across all transfers. No new dependencies or assets. The solo scene test and network convergence test cover arrival, dormancy and replay.

Reference decision, Stage 9A: the atlas follows the procedural-world guidance in `OSS_LANDSCAPE.md` (generate immutable starting geography and append changes; save the content digest; integer world cells with local coordinates; no silent regeneration of visited regions). World position is a region `[x, z]` plus local millimetres. The save stores the bundle digest per region instead of terrain. The zone-transfer rule there (one writer per transfer) holds trivially: one `Atlas` in one process moves the actor between two of its own simulations inside one tick. No dependency was added and no reference project was read for this change. Not adopted: a spatial streaming or floating-origin crate, because nothing renders more than one region yet.

Known defect fixed in this change: `Terrain::walk` rounded the capsule centre to the nearest millimetre. A centre rounded down sat inside the character controller's skin and every later sweep returned zero motion, so a walker on flat ground stopped for good. Height now rounds up. `walkers_cross_flat_ground_without_sticking` covers it.

Known defect fixed in the review follow-up: a player response that ran out during a storm was counted as one more second of an outdoor visit before the storm rule applied. `Routine::decide` now ends the response first. `a_response_that_ends_in_a_storm_earns_no_credit_and_sends_the_resident_in` covers it.

Crafting and commissions reuse the inventory, Bevy input and UI, Lightyear owner messages and bounded plaza hearsay. No new dependency or asset. Recipe selection stays local. The journal records the resulting craft or use slot. `Crafter` carries the current streak and remaining charges across regions. `Routine` saves the last fulfilled day independently of the 32 memories, so eviction cannot reopen an order. New fields default to absent for old JSON, and untrained Cooking and Alchemy retain the four-value skill encoding. Region schema 5 and Atlas schema 1 remain readable. The separate flooded-road terminal journal is unchanged.

On restore, `Simulation::adopt` checks the retained commission receipts through `Routine::valid`. Each receipt must be on a later day than the preceding one, and the newest must match the completion marker. Losing all receipts through ordinary eviction is valid. Occupied Atlas regions run this check on load, stored regions on entry.

`fitting::fit` skips a resident whose slot is missing from the current village. It can retry on a later frame because the rig remains unfitted. The combined CPU scene uses the existing Bevy systems and a minimal VRM skeleton to check editing, speech, motion and removal of a bone between frames.

Stage 6B uses the existing Bevy UI and input stack. The HUD reads the simulation inventory, task duration, levels and resident trust. A toast reads the actual stamped product or the recipient of a successful gift. No presentation state enters the journal. The seed 42 client test drives all three actions and replays the accepted stream. The smoke test holds F twice through the same input sampler. No new library or art asset was needed.

Stage 7B reuses Bevy UI and the existing profile and clock plates, following the Content and UI row of the adoption matrix. No new dependency or asset. `hud::refresh` reads `Simulation::local_event` and `shortage` directly. Within 8 m, it reads the nearest resident's relationship with actor 0. A space request lasts while the current day is below `space_until`. Help and gifts remain available under the simulation rules. The card shows the last episode separately from the last confidence because only the latter records an exact tick. `Routine::confidences(0)` controls disclosure. The client resolves teller and witness slots against the same simulation. No additional journal entries or save changes.

## Open-source integration decisions

Versions are the exact `=` pins in the crate manifests. Licences are the `license` field of each crate's manifest in the local cargo registry, read on 2026-12-17 JST. `SPEC.md` allows MIT, Apache-2.0, BSD, Zlib and PostgreSQL licences for direct dependencies, and also BSL-1.0 (Boost), ISC, MIT-0 and Unicode-3.0 for transitive ones.

| Crate | Pin | Declared licence | Used by | Decision |
|---|---|---|---|---|
| `bevy` | 0.20.1 | MIT OR Apache-2.0 | `elnath_client` | Full engine in the client only: window, renderer, assets, schedules. |
| `bevy_ecs`, `bevy_app` | 0.20.1 | MIT OR Apache-2.0 | `elnath_sim`, `elnath_net` | Both take only these, `default-features = false` with `std`. They get ECS storage and `FixedUpdate` without a renderer or window. |
| `bevy_state` | 0.20.1 | MIT OR Apache-2.0 | `elnath_net` | Lightyear's plugins need `StatesPlugin`, which `DefaultPlugins` would otherwise supply. |
| `bevy_time` | 0.20.1 | MIT OR Apache-2.0 | `elnath_net` | `Time<Real>` measures bandwidth intervals. In tests `TimeUpdateStrategy::ManualDuration` advances each app one tick per update, so the tests do not read the wall clock. |
| `lightyear` | 0.31.0 | MIT OR Apache-2.0 | `elnath_net` | Adopted for M2. Features `std`, `client`, `server`, `replication`, `udp`, `netcode`, `crossbeam` only. Used for the netcode handshake and encryption, UDP and in-process links, reliable ordered messages, component replication and room-based visibility. Prediction, interpolation, input and web transport features are off. See the trial result below. |
| `lightyear_link` | 0.31.0 | MIT OR Apache-2.0 | `elnath_net` | Already in the lockfile. The direct pin enables `test_utils`, which in this version exposes only read-only iterators on the incoming and outgoing queues. The meter neither drains nor copies payloads. |
| `bevy_replicon` | 0.45.11 | MIT OR Apache-2.0 | `elnath_net` | Lightyear 0.31.0's replication backend (`lightyear_replication` and `lightyear_messages` depend on it). Pinned directly so the lockfile cannot move it. `elnath_net` calls no Replicon API itself. |
| `bevy_rapier3d` | 0.37.0 | Apache-2.0 | `elnath_sim` | `default-features = false`, features `dim3` and `enhanced-determinism`. Two uses: `Collider::ball` bounds the flooded-road `move`, and `KinematicCharacterController::move_shape` sweeps capsules against a heightfield, four region walls and one cuboid per building in `Terrain::walk`. No Rapier plugin or physics step runs. |
| `symbios-ground` | 0.4.2 | MIT | `elnath_worldgen` | `HeightMap`, `ThermalErosion` and `SplatMapper` produce eroded heights and biome weights (`crates/elnath_worldgen/src/terrain.rs`, `lib.rs`). |
| `symbios-shape` | 0.5.0 | MIT | `elnath_worldgen` | Shape grammar `Interpreter` derives each building's volumes (`grammar` in `settlement.rs`). |
| `ghx_proc_gen` | 0.10.0 | MIT OR Apache-2.0 | `elnath_worldgen` | Wave-function-collapse solver lays out the lot kinds under adjacency rules (`layout` in `settlement.rs`). |
| `bevy_symbios_ground` | 0.8.0 | MIT | `elnath_client` | `default-features = false`. `HeightMapMeshBuilder` turns region heights into the terrain mesh (`setup`). |
| `bevy_grass` | 0.20.6 | MIT | `elnath_client` | `GrassPlugin` and `GrassAssets::plant` use the region heights, biome weights and a dry-ground mask. The interpolated player carries `GrassInteractor`. No physics integration or journal writes. |
| `bevy_vrm1` | 0.11.1 | MIT OR Apache-2.0 | `elnath_client` | `DressingRoom::dress` loads the MIT traveler and idle clip. After scene spawn, `silk::dress` binds the fixture textures and one skinned outline hull per eligible part before extraction. Opaque skinned MToon parts on the player override also enter Silk. Procedural meshes remain the missing-file fallback. |

Other direct dependencies:

| Crate | Pin | Declared licence | Used by | Use |
|---|---|---|---|---|
| `fluent-bundle` | 0.16.0 | MIT OR Apache-2.0 | `elnath_client` | Embedded speech patterns, typed arguments and plural rules |
| `unic-langid` | 0.9.6 | MIT OR Apache-2.0 | `elnath_client` | Parse and normalize locale tags |
| `noise` | 0.9.0 | Apache-2.0/MIT | `elnath_worldgen` | Base terrain noise |
| `image` | 0.25.10 | MIT OR Apache-2.0 | `elnath_client` | Embedded paint and HUD PNGs, mip generation and smoke capture verification |
| `blake3` | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | `elnath_core`, `elnath_net` | `digest`. `elnath_net` uses keyed mode as the seat token MAC. Same pin, no new package. |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | core, sim, client | Wire and save formats, QA report |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | core, sim, worldgen, client | Wire and save formats, QA report |

PostgreSQL remains outside the manifests. Bevy already supplies `bevy_audio` through its default features.

### Resident dialogue

- `elnath_core::Dialogue` carries typed alternatives and parameters without serialization. After acceptance, `Simulation::reply` checks standing and reads only `Routine::confidences(actor)` for news. Help prefers permitted news, then a daily offer, then the favour count. Gift replies use the item's stamp and the commission episode.
- `Options::parse` accepts `--locale`. `Speech` embeds both FTL files and selects English for malformed or unsupported tags. Fluent owns word order, item labels and plural forms. `every_key_formats_in_every_locale` checks parsing, duplicate IDs, missing keys, variable resolution and count branches. All nine added packages offer MIT or Apache-2.0, with Apache-2.0 selected for `self_cell`.
- `Conversation::present_reply` gives one resolved line to `Feedback::speech` and `expression::Reply`. The existing HUD toast lasts at least the estimated speech duration. Neither strings nor locale enter the journal, wire protocol, checkpoints or quest logic. The Japanese sample uses romaji for the Latin font and approximate vowel driver.

### Lightyear trial result

Checked on 2026-12-17 JST with `cargo tree --locked -p elnath_net -e normal,build` per target. `cargo-deny` is not installed, so licences are the declared `license` fields. Licence files were not read.

| Question | Result |
|---|---|
| Bevy conflict | None. One `bevy_*` 0.20.1 family resolves for the whole workspace. |
| Packages linked by `elnath_net` | 216 on x86_64 Linux, 217 on x86_64 Windows, 218 on aarch64 macOS. 86 more than `elnath_sim` alone on Linux. |
| Copyleft in the linked set | None. No MPL, GPL, LGPL, AGPL, EPL or CDDL on any of the three targets. Across the three targets the 226 distinct packages declare: MIT and Apache-2.0 combinations 210, Zlib or a Zlib option 7, Unlicense OR MIT 2, BSD-2-Clause option 2, CC0-1.0 options 2 (`blake3`, `constant_time_eq`), BSD-3-Clause 1 (`subtle`), BSL-1.0 1 (`xxhash-rust`), (MIT OR Apache-2.0) AND Unicode-3.0 1. |
| GPU or window crates in the linked set | None: no `wgpu`, `naga`, `winit`, `bevy_render`, `bevy_pbr`, `bevy_window`, `bevy_asset`, audio, X11 or Wayland crate. |
| Copyleft in `Cargo.lock` only | `dyn-eq 0.1.4` is MPL-2.0. Cargo records it because Lightyear's optional `leafwing` input feature names `leafwing-input-manager`, which depends on it. `cargo tree --workspace --target all -e all -i dyn-eq` prints nothing: it is never downloaded for a build, compiled or linked. Enabling Lightyear's `leafwing` feature would link it and is not allowed under `SPEC.md`. |
| Other lock-only entries | `Cargo.lock` grew from 627 to 848 registry packages. Most of the 221 are inactive optional or wasm-only Lightyear dependencies (web transport, prediction, Avian, Steam). |
| Advisories on the 221 new packages | OSV query on 2026-12-17 JST: one, RUSTSEC-2026-0543, `chrono 0.4.46` is unmaintained, all versions affected, no vulnerability reported. `lightyear_core 0.31.0` requires chrono and `elnath_net` links it. `.osv-scanner.toml` ignores it until 2027-03-01. |
| Fallback protocol | Not needed and not written. |

### Mechanics regression coverage

The checks reuse the existing Bevy, Rapier, Lightyear and JSON fixtures. The input grid in `region_sim.rs` checks all 225 combinations without advancing rejected frames. The tests in `atlas.rs` compare restored and uninterrupted runs after every step, including 120 immediate border reversals. The network tests exercise sequence ordering on a seat and use two in-process clients to check reconnects and visibility. The combined client and server share the wrapping sequence comparison in `elnath_net::newer`. This covers stale submissions and prediction history at rollover.

### Stage 8B local multiplayer

The binaries reuse the M2 Lightyear and Replicon selection in the OSS adoption matrix. The server uses the existing generator on demand and Bevy schedule runner. No second transport or new registry dependency. Build the server separately to keep client render features out of the dependency graph. The trial counts above predate the generator dependency.

Both entry points restrict the shared development key to IPv4 loopback. The server retains seat ownership but removes disconnected bodies. Desktop sessions generate fresh IDs. The owner message now carries the region ID, material, skill values, work durations, remaining charges, orders by resident slot and known resident slots. Protocol version 4 requires matching client and server builds. Terminal saves and region replay formats are unchanged.

### M2 movement and measurements

The desktop keeps the Stage 8B Lightyear transport and ordered replacement holds. Protocol 4 pairs `OwnerState.seq` with the server body including support and vertical velocity. Rebuild both ends together. Pose replication can arrive separately. Save formats and journal frames are unchanged.

- `online::send` passes successful submissions to `Prediction`. Within one submission, a checkpoint with more remaining ticks than the last acknowledgement is stale. Equal counts still allow airborne motion after a hold ends. Only elapsed movement steps are replayed, bounded to 120 ticks. `MovementTerrain` uses the same static Rapier sweeps as the server without constructing a client simulation. The desktop interpolates fractional ticks, decays visual errors over 75 ms and snaps above 1 m. Only transforms use these estimates. The HUD and action checks read authoritative data.
- `RemotePoses` uses a shared three-tick delay and up to 16 samples per visible identity. It interpolates positions, derives facing from travel, holds during underruns and discards departed tracks. The protocol carries no orientation. No NPC decisions run locally.
- `metrics.rs` measures step plus publish with a monotonic clock. Recording uses a fixed 60-entry ring. The getter sorts a stack copy for nearest-rank p50, p95 and maximum. Link payload counts include handshake and retransmissions. Rates divide by actual elapsed time at intervals of at least one second. The server logs every 300 simulation ticks. This excludes socket and IP headers and does not verify successful delivery.
- The movement and meter unit tests cover delayed acknowledgements, monotonic interpolation and rate normalization. `tests/udp.rs` drops a client datagram, delays server processing, verifies both link totals, follows a second player and checks disconnects. In `tests/convergence.rs`, the client test system drains encrypted packets after link receive and before netcode. It drops every thirteenth eligible packet and delays every seventh behind a newer one, with delayed delivery taking priority. Each crossing starts with 360 impaired frames, then drains on a clean link. A v4 netcode token cannot connect and a v5 link without a seat token gets no seat. No WAN or load qualification.

### M2 issued seat tokens

Protocol 5 carries a 66-byte `SeatToken` in the netcode connect token's 256-byte user data: protocol, seat (65535 for open), client id, issue and expiry in Unix seconds, then a 32-byte BLAKE3 keyed MAC. The zone verifies it once per connection. Tokens issued before a restart remain valid if the seat key file is unchanged. Save formats, replay frames and the owner message are unchanged.

- `elnath_server --issue <seat|open> --client-id <id>` prints a token from the key in `--seat-key-file` (64 hex digits) or the public loopback seat key. Serving with a key file refuses development tokens.
- `elnath_client --connect <addr> --token <hex>` uses the token's client id for netcode. Without `--token` the desktop signs an open claim with the public key and prints a seat-bound token after it is seated.
- `tests/seat_tokens.rs` checks every refusal path with the atlas paused and byte-compared. `tests/seat_recovery.rs` restarts a UDP server from its save and checks that both players return to their own seats regardless of join order.
- Limits: no revocation, no login service and a public netcode key. A refused link stays connected until the client gives up, and netcode ignores a retry from the same client id until then.

## Preview art

`paint::register` decodes the [original MIT sheets](../assets/textures/README.md) once. World-space projection keeps the scale constant across lots. The water normal and foam channels are linear. Crossed foliage cards use the same alpha cutoff for color and shadow depth. `hud::refresh` reads proximity and profiles from the preview and weather from the shared clock. `scenery::lighting` drives the sun and fog tint. The chase camera uses HDR via `Bloom` and TonyMcMapface tonemapping.

The dependency trial resolved both grass and `bevy_flora` 0.48.0 on Bevy 0.20.1. Grass adds only one MIT package. The existing trees keep their hand-painted leaf cards and share ellipsoid normals per bough, so the client needs no second tree generator. The grass field requires compute shaders. Hidden smoke verifies nonzero GPU blade counts. It does not measure the depth of a footprint.

The bundled shader reads the current skinned joint axes, including gaze, and the sun direction. A head-local two-channel sweep shapes the warm cheek and jaw boundary. The painted hair crest remains visible as the narrow moving highlight crosses the locks. The upper iris reflection receives less fog tint. Tinted hulls taper from 1.55 pixels near the portrait camera to 1.05 pixels at plaza distance, capped at 22 mm. Each vertex follows one joint. Presentation time drives staggered blinks and wind. The clip and springs move the shoulders, scarf ribbon and ponytail.

`DressingRoom::dress` marks the local player override with `CustomAvatar`. Before extraction, `silk::dress` replaces opaque skinned MToon materials, preserving the base texture and linear shade. Black or white shade defaults use a neutral fallback. A positive finite MToon world width enables the distance-limited hull except on [excluded details](../assets/avatars/README.md#local-vrm-conventions). With vertex colors the stroke scales by `min(width / 0.00055 m, 1) * COLOR_0.a`. Without them it scales by `width / (width + 0.00045 m)`. For a split first-person head mesh, Silk recovers the missing name from a sibling with the same MToon handle. Custom faces use the red and green MToon shading shift fields for opposite head-local light directions. The antialiased split moves from 0.47 at the side to 0.42 at full front. Downward normals dim the jaw and suppress the warm edge without shifting the split. Overhead light fades to the normal-based ramp. Faces without that texture use the ramp alone, with up to ±0.117 relief and separate underside shading. Sclera and unmapped irises keep their original UVs, upper-lid shading and light floor. Unmapped irises keep their single moving glint. Carbon and named garments use a two-step cloth ramp with muted sheen. Both passes apply Bevy morph offsets before skinning. `fitting::fit` restores authored colors on palette reset and leaves Aster joint offsets at zero. The importer still handles alpha cutouts, transparent materials, unskinned parts, plain PBR and overlays. Hidden Vulkan smoke logs local surfaces and hulls separately from the exact bundled counts.

For opaque custom irises, the [optional HDMF sheet](../assets/avatars/README.md#local-vrm-conventions) reuses the MToon shift slot. `silk::linear_hdmf` reuses linear images or copies the imported sRGB bytes into a linear texture shared by parts dressed together. This preserves the source for color users. Following [Weytant_V's eye breakdown](https://x.com/Weytant_V/status/2133862656205529410), `iris_frame` uses world and UV derivatives to follow mirrored sheets. `recessed_uv` samples green at zero, half and full depth and interpolates the first crossing. The UV depth scale is 0.16, the soft limit is 0.5 and the offset fades over the lightest 20% of green. Highlight motion is limited to 0.05 UV units. Paint and the red N·H lobe move together. The blue ring, lid and two procedural highlights stay on the surface. The lower caustic moves against the key and retains a dim core. No new bindings, dependencies or external art.

`scenery::lighting` derives `RimLight` from the solo or replicated clock, or the QA preset. `silk::dress` updates existing materials on a palette change and assigns the current colors to new rigs. The shader blends shadow and sun colors independently of the fog wash. Dawn uses peach and gold, midday uses sky blue and cyan, and dusk uses indigo and magenta. Rain and storms raise rim intensity by 18%.

### Local weather and audio

- `atmosphere::read_sky` reads the solo journal or connected snapshot once per frame. The QA preset overrides only this presentation copy. Sun, fog, motes, rain, lamps and ambience share it.
- `stream` replaces 560 pooled flecks, two plaza lanterns and one lamp per forge with the other `RegionVisual` entities. Clear and Breeze use 86 flecks. World-space wrapping follows the traveler and fades the edges and near-camera particles. Rain and Storm use wind-slanted streaks. No roof collision, wetness simulation or additional physics.
- Lamp intensity and paper emission fade over two seconds. Frozen QA views sample the target level directly. `lantern.wgsl` reads Bevy's clustered point lights in both Paint and Silk. Local Silk parts receive the same lantern light.
- `sound::prepare` synthesizes eight original mono 16 kHz float PCM clips in memory. Two looping Bevy players crossfade with the weather. Without an output sink, one-shots are discarded. M changes only the session mix and HUD, including the optional voice sink. Hidden captures skip the procedural bank.
- `Gait::footfall` shares foot contact phase with posing. Solo feedback follows accepted work and filled orders. Connected feedback uses owner practice and inventory changes, so multiple completions between snapshots can coalesce. The server receives no sound or render state.
- The OSS shortlist recommends built-in Bevy playback for simple cues. Reuse the existing `Voice` decoder, Bevy meshes and clustered lighting. No extra mixer, particle plugin, samples or lockfile changes.

### Facial performance

- `generate_traveler.py` refines the portrait grid on both public rigs. It displaces the sockets, brows, cheeks, bridge, nose tip, lips and chin along +Z. Relief gradients adjust the exported normals most strongly near the centerline and sockets. Eye ribbons and irises sit deeper with the same gaze pivots. The resulting face has 9,393 vertices per rig. Crowd frame cost has not been profiled.
- `silk::dress` reuses the bundled MToon shift texture. `silk.wesl::face_light` combines its two distance fields with the head-local sun and sculpted normals. A narrow warm edge follows the shadow. The upper lid darkens both eye sheets at low V. This is an artistic scattering approximation. No new shader bindings, packages or external art. The lip relief stays fixed as the painted mouth moves.
- `live::advance` emits `Reply` only after an accepted greeting, help or gift. The HUD and the addressed resident share the line. Online, `receive` uses the replicated met list and acknowledged, unrejected gifts. It has no private standing or hearsay and emits no help line.
- `expression::animate` runs on presentation time. Each root has an independent blink interval, asymmetric eyelid curve and damped mood. `ExpressionOverrides` goes through the existing `bevy_vrm1` resolution pass. Aster supplies an empty morph table. `silk::paint_expression` reads `EffectiveExpressionWeights` after that pass and updates the painted mouth and eyelids. The public avatar file has no morph targets. The shader depends on its portrait UVs.
- `DressingRoom::dress` gives the custom player a persistent `Performance` and overrides. The importer owns morph binds and expression settings. Idle channels release back to VRMA after blinks and PCM playback. `voice::play` targets the player controller and ignores overlays. Smoke checks all declared custom weights when present. Solo custom smoke places the rendered player on paving outside the pool. The simulation and QA suite retain their original positions.
- `voice::register` uses Bevy audio for bounded local PCM playback. `Voice::at` reads 25 ms around the sink position. `viseme::spectrum` uses Hann-windowed Goertzel bins and five pairs of formant bands. A shared exponential blend preserves a total weight at or below one. Latin-script replies use timed letters and vowel pairs. Both are approximations. The uLipSync reference informed the goal. No upstream source, new dependency or voice asset was imported.
- No changes to intents, replay, saves, simulation ticks or network payloads. Synthetic vowel, playhead, blink and solo interaction tests exercise the controller. Hidden Vulkan smoke checks the expression table, pipeline errors, all 26 painted primitives and 15 outlines per bundled rig, and reads back a speaking portrait. The earlier isolated PCM smoke exercised the audio sink. Human timing and speaker diversity remain untested.

The [paint generator](../tools/generate_textures.py) seeds its brushes on each run. The generator exports the original painted traveler and a layered variant with the same maps. The desktop uses the layered file with the shared idle clip. Both rigs pack separate cloth and hair sheets. Silk reads the red channel of the hair shading shift texture as a specular mask. A zero MToon shift scale leaves the original ramp intact in other viewers. `python -B tools/test_textures.py` checks regenerated pixels, embedded images, material slots and contrast.

### Humanoid motion

`Model::spawn` gives each VRM its own `secondary::Response`. Its `Gait` advances from the same fixed samples as the springs. Solo uses `Motion` after `advance`. Connected clients use elapsed snapshot ticks and discard history after a gap over 12 ticks. Horizontal speed drives a continuous phase and blends the walk into a run. Acceleration and signed turns feed decaying torso rotations. Clearance above `Valley::point` drives takeoff and landing with separate thresholds. Work comes from the solo task or owner snapshot. `react` reads accepted replies for the player and addressed resident. Connected gifts check the acknowledged sequence and rejection before issuing a reply.

`locomotion::bind` reads humanoid entity links and model-relative rest transforms from the existing `bevy_vrm1` importer. Chest is optional. `restore_clip` restores sampled channels before Bevy animation to prevent accumulation on unkeyed joints. `pose` blends rotations after animation and before transform propagation. It adjusts bones and localized contact shadows under the VRM root. Breathing retains chest scale ownership. Gaze, expressions and springs retain their existing passes. Actor positions, 60 Hz journals, saves and network messages are unchanged.

`scenery::spawn` records the same slab and pool dimensions and heights it draws. `Paving::height` takes the highest covering surface or terrain at each ankle, heel, toe and lateral sample. The two-link solver accounts for fitted scale and bent rest legs. The pelvis keeps the lower foot in reach. The stance path offsets forward travel at steady speed.

`Footwear::sole` measures the bottom of the imported foot and toe bounds at bind time, falling back to the rig origin plane. A shared feathered mesh with 0.45 peak opacity under each foot shrinks through swing and flight. Overlays omit the shadow. Hidden custom smoke logs clearance from propagated foot transforms in millimetres. This measures the rest sole plane. Morph changes to footwear, rotated mesh bounds, disconnected surfaces and very short legs need visual review. The ozz-animation sample remains a reference. No C++ bindings, dependency or new animation asset was added.

### Soft tissue and cloth

`Model::spawn` attaches `secondary::Response` to the VRM child. In solo play `secondary::solo` reads the displacement after each `live::advance`. Online, `replicated` divides displacement by elapsed server ticks and resets after gaps over 12 ticks. Neither path writes actor transforms, commands or journal data. Vertical speed transitions approximate takeoff and landing. The controller integrates a damped spring at 60 Hz with a 35 mm displacement limit.

`load` adds at most 0.65 m/s to the world-space external velocity used by `bevy_vrm1` for each stock joint. `restore` returns the authored gravity after the solve. The plugin retains drag and sphere collision handling. Version 0.11.1 parses capsules but does not solve them. Only the bundled rotation-only rig gets `breathe` on the rest chest scale. The layered traveler has ribbon (19→20) and ponytail (21→22) chains with no colliders. The jacket and scarf remain skinned. The bundled rigs have no regional masks. Cloth remains open. The hidden capture checks chest scales and material bindings. Replay, impulse, packet spacing and recovery have separate client tests.

On `Initialized`, `secondary::bind::inspect` decodes the retained glTF spring JSON using the pinned importer's schema. It checks ancestry and ordered `SpringRoot` joints, centers and collider memberships against the instance's `VrmNodeIndex` entities. Multiple shapes may share a node. A center may equal its first joint, but neither it nor its ancestors may belong to another chain. As a stricter-than-spec guard, the client rejects negative `gravityPower`, `hitRadius` and collider `radius` values. Invalid bindings produce diagnostics and no trace targets. Stock keeps those rigs. The default mode is `--secondary stock`.

With `--secondary xpbd`, `spring::takeover` preflights the whole player rig after expression propagation. A single deferred command moves its roots into `Owned` before legacy wind and `SpringBone`. Residents and overlays stay on stock. Both paths read the same fitted `SpringJointProps`. Managed joints skip legacy wind. The solver measures fitted world lengths before rotating pair heads. With nonuniform inherited scale, including Aster's breathing, it corrects the endpoint translation along the solved direction. Skipped nodes and bone scales stay unchanged. It restores animation channels before the next clip sample. Removing `Owned` restores the same channels, clears `Managed` and returns the roots to stock. Reinitialization validates the returned or newly imported roots before seeding new history. Restart with the stock flag to roll back.

The presentation clock samples orthonormal chest, hips, head and limb poses at 120 Hz, capped at four substeps. It uses shortest-arc interpolation, quaternion logarithms and a 12 Hz acceleration filter. Pause freezes the clock. A frame hitch drops debt beyond four steps and preserves history. A discontinuity over 1 m, a packet gap over 12 ticks, a seek or an invalid pose resets history. Authored spring drag advances at 60 Hz in center or world space. The solver propagates skipped bones parent first and checks the displayed interpolation again for contact.

This first XPBD mode uses hard length and contact constraints. Sphere and capsule tests use transformed endpoints, a conservative radius bound including inherited shear, a bounded sweep and four projection passes. For a tilting shaft, the solver tests clearance over the whole path using separating planes and endpoint travel bounds. It reduces a conservative displacement along the initial normal by bisection. Each candidate must clear the interpolated capsule, including its endpoints. If the subdivision budget runs out, the solver retains the last proven displacement, which can overcorrect a grazing contact. The rotating sweep treats up to 10 micrometres of initial overlap as touching at the start and uses the full final radius. This keeps the search available for a later shaft crossing after an endpoint separates. If restoring the fitted length would cross the swept contact plane, the solver chooses a point where that plane intersects the length sphere. It rechecks changed paths on subsequent passes. When competing sweeps leave penetration above 0.01 mm, the solver runs the same static contact passes used for display before saving tail history. Conflicting constraints can prevent simultaneous clearance along the path and at the endpoint. A zero-length capsule is a sphere. Overlapping or unreachable constraints can leave residual penetration. These contacts affect joint chains only.

With a local v1 sidecar, `render::attach` verifies the player skin after fitting, including the rendered vertex order after the importer's first-person split. Invalid tables leave the spring path intact. Each of nine cages follows its own animated anchor on the same 120 Hz clock. Four XPBD sweeps project pinned points, directional attachment, edge lengths, signed tetrahedral volume and ellipsoidal travel. The bind target cancels the predicted static sag. Managed breathing moves the chest target. There is no second chest scale driver. Volume errors above 5% trigger backtracking and inversions invalidate the step.

Silk reads static sparse rows and four world offsets per region. The forward and shadow vertices share the post-skin offset. The ink hull extrudes afterward. Tangent pairs use the surrounding triangle and fall back to the inverse-transpose normal. The client keeps morph channels and expands bounds. V1 supports opaque Silk and simple opaque base-color materials. Unsupported parts keep their original material.

For regional QA, run `--secondary xpbd --avatar FILE.vrm --motion-qa DIR`. The first two controlled holds apply integrated vertical acceleration of +6 and -6 m/s^2 for 100 ms starting at ticks 150 and 210. The last hold starts at 1140. The report records per-region sag, pulse extrema, volume error and delayed forward-vertex samples by tick. Each GPU row contains world position, unit normal and displacement in metres. QA compares the displacement with an independent double-precision interpolation. Set `ELNATH_QA_DISCONNECT_SKIN=1` only for the negative control. It zeros the GPU offsets while keeping CPU motion and must fail capture.

Run `cargo run --locked -p elnath_client -- --secondary stock --motion-qa DIR` with a fresh directory outside Git. Add `--avatar FILE.vrm` for a local rig. Optional `--expect-inventory CHAINS:COLLIDERS:GROUPS` requires an exact match before warmup. The hidden Vulkan run uses manual 60 Hz input on seed 42, including direction reversals and a jump. `motion_report.json` includes the compile-time Git revision and dirty flag, SHA-256 hashes via the already locked RustCrypto `sha2`, inventory and replay evidence without avatar paths. The build stamp watches existing workspace and package entries except `target` and `.git`, plus the Git head, index, head reflog and available loose or packed refs. A new file directly under a workspace or package root alone may need another watched change to refresh the dirty flag. Once the directory is reserved, a synced interruption report stays in place until the completed report replaces it. Handled failures include the reason and available samples, including a sample that exceeds the length limit. Mismatches fail capture. A rig with zero chains requires a valid regional binding in XPBD mode. `skipped_ticks` counts missing simulation ticks in the sample sequence. Run `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture` for independent replay. The XPBD report includes solver steps, resets, contact corrections and residuals. Final world transforms must stay within 0.5 mm of each fitted length. The synthetic capsule test compares the same modified public ribbon in both modes. Correction counts include repeated passes. GPU checks at other render rates and human motion review remain open.

Retain the existing VRM pipeline. [bevy_human 0.5.0](https://docs.rs/bevy_human/0.5.0/bevy_human/) targets Bevy 0.20, but its default IPS feature links MPL-2.0. Disabling it still leaves external packs and a separate animation library for rigged recipes. No packs were imported or compiled.

### Hidden capture evidence

The Argus visual pass reuses Bevy screenshot readback, `image` and the workspace JSON pins. Susuki and unity-mcp remain design references. `smoke::save` waits for each verified 1280x720 PNG before changing shots. It samples every fourth pixel per axis in the central half, requiring mean luma above 1 on a 0 to 255 scale and variance above 1. The 32-color minimum excludes the editor area from 70% of the frame width onward. `qa_report.json` schema 1 records the actual world weather under `world_clock.weather` separately from each shot's lighting. Scene counts cover all loaded rigs, Silk mesh bindings and GPU blades at the first plaza view. Local overrides use their own materials.

`hidden_suite_matches_solo_replay` checks the bundled avatar, 12 distinct decoded frames and an independent CPU digest. It needs a Vulkan desktop and runs separately from the CPU gates. Pixel checks cannot establish framing, motion quality or shader fidelity.

## Open issues

| Issue | Evidence | Owner action needed |
|---|---|---|
| No licence gate | `cargo metadata --locked` on 2026-12-17 JST: 848 registry packages, each with a `license` field. 34 have no MIT, Apache-2.0, BSD or Zlib option: Unicode-3.0 22, ISC 5, MIT-0 3, BSL-1.0 3, MPL-2.0 1. `SPEC.md` allows the first four for transitive dependencies. The MPL-2.0 package is `dyn-eq 0.1.4`, an inactive optional Lightyear dependency that no build links (see the Lightyear trial result). Two packages list LGPL-2.1-or-later as one choice beside MIT OR Apache-2.0. Licence files and notices were not read. Nothing in CI repeats this. | Add a licence gate (for example `cargo-deny`) if wanted. |
| Advisories in `Cargo.lock` | OSV query on 2026-12-17 JST for the 626 registry packages before `elnath_net`, and a second query for the 221 it added, returned 12 advisories on 4 transitive packages: `chrono 0.4.46` (RUSTSEC-2026-0543, unmaintained, required by `lightyear_core 0.31.0`); `heapless 0.8.0` (RUSTSEC-2026-0574 to -0582, unsound, fixed in 0.9.4, reached from `elnath_sim` through `rapier3d 0.36.1` → `parry3d 0.31.1` → `rstar 0.13.1`, which requires heapless 0.8); `paste 1.0.15` (RUSTSEC-2024-0436, unmaintained, through `bevy_vrm1`); `ttf-parser 0.25.1` (RUSTSEC-2026-0192, unmaintained, through `winit` → `sctk-adwaita`). `.osv-scanner.toml` ignores these 12 IDs until 2027-03-01. Whether `rstar` reaches the affected heapless APIs was not audited. | Recheck upstream before 2027-03-01. Upgrade and delete each entry when a fixed release exists. |
| Minimum toolchain untested | `rust-version` is 1.97.1. Local runs and CI use 1.100.1. | Add a 1.97.1 job if the minimum matters. |
| Netcode key is public | Seat tokens decide seats, but both binaries use the public `LOOPBACK_KEY` for netcode, so clients mint their own netcode connect tokens and anyone who can read the connect packet can replay its seat token for that client id until expiry. There is no revocation list. | Issue netcode connect tokens with a private key from a login service, and keep seat keys out of the repository, before any server leaves a developer machine. |
| Client outside CI | CI builds and tests the four headless crates only. Nothing checks the client on a runner. Local Windows checks include a hidden Vulkan capture. | Add a client check job if wanted (needs Linux system packages for windowing and audio). |

## Gates

`.github/workflows/ci.yml` runs on every push and pull request:

| Job | Commands |
|---|---|
| `rust` | `cargo fmt --all -- --check`; `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_net --all-targets -- -D warnings`; `cargo test --locked` on the same four crates |
| `architecture-map` | `python3 -I -B tools/generate_architecture_map.py --check`; `python3 -I -B tools/test_architecture_map.py` |
| `osv` | `google/osv-scanner-action` v2.8.0 on `Cargo.lock` with `--config=.osv-scanner.toml` |

Actions are pinned to commit SHAs. The workflow token is read-only. `.osv-scanner.toml` has not been run through `osv-scanner` locally; the scanner is not installed on the development host.

## Architecture map

`tools/generate_architecture_map.py` writes `docs/ARCHITECTURE_MAP.md` from the manifests and Rust sources. Python standard library only. Output is deterministic.

| Task | Command |
|---|---|
| Regenerate | `python -I -B tools/generate_architecture_map.py` |
| Check it is current | `python -I -B tools/generate_architecture_map.py --check` (exit 1 and a diff if stale) |
| Test the generator | `python -I -B tools/test_architecture_map.py` |

Limits: the generator matches text, not types. It resolves calls by name, so a method name shared by two types is left unresolved rather than guessed (example: `Journal::play` shows no test callers because a test helper is also named `play`). Macro-generated code and trait dispatch are not followed.
