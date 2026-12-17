# Elnath systems

Scope: which crate owns what, where the boundaries are, and which open-source crates are integrated and why.
Call paths and line numbers are in `docs/ARCHITECTURE_MAP.md`. Feature status is in `docs/FEATURE_CATALOG.md`.

## Crate ownership

| Crate | Kind | Owns | Must not contain |
|---|---|---|---|
| `elnath_core` | library | Wire types (`Command`, `Intent`, `Outcome`, `Actor`), `digest` (BLAKE3 over canonical JSON), `ValleyMap` and its validation, the region schema (`Region`, `Settlement`, `Building`, `Resident`, `Npc`) and `WorldBundle` | Bevy, physics, file or network I/O, generation |
| `elnath_sim` | library and binary `elnath` | Expedition rules (`Game`, `Valley`, `Player`), the fixed-tick schedule, the save journal, the terminal front end, the world clock and weather (`clock.rs`), resident decisions, bonds and memories (`routine.rs`), the continuous region simulation and its checkpoints (`simulation.rs`), capsule movement on terrain (`terrain.rs`) | Rendering, windowing, terrain generation |
| `elnath_worldgen` | library and binary `elnath_worldgen` | Region generation: heights, erosion, water, biome weights, scatter, settlement grading, lots, roads, plaza and seeded residents | Game rules, rendering, save files |
| `elnath_client` | binary | Desktop client: window, terrain mesh, scenery, avatars, HUD, walking and camera input, smoke capture | Game rules, generation logic, save files |

Dependency direction, from the crate manifests:

```text
elnath_client → elnath_worldgen → elnath_core
elnath_client → elnath_core
elnath_client → elnath_sim (Simulation, RegionIntent, WorldClock)
elnath_sim    → elnath_core
```

`elnath_sim` and `elnath_worldgen` do not depend on each other. The desktop client passes the generated bundle to `Simulation::new` before moving the buildings into scenery. The simulation owns movement, relationships, weather and time.

`Cargo.toml` `default-members` are the three headless crates. A bare `cargo build` or `cargo test` skips `elnath_client`.

## Implementation boundaries

`docs/ARCHITECTURE_MAP.md` holds `file:line` for every function named here.

| Boundary | Rule in the code | Where |
|---|---|---|
| Commands | All flooded-road state changes go through `Game::submit` with a `Command` from `elnath_core`. `Game::apply` is private. | `crates/elnath_sim/src/lib.rs` |
| Time | State advances only when `Game::advance` runs the `FixedUpdate` schedule (`step`), or when `Simulation::step` is called. The flooded road uses 30 Hz. Each region step advances one 60 Hz tick. No wall clock is read. | `lib.rs`, `simulation.rs` |
| World clock | `WorldClock::at(seed, tick)` is a pure function. Day, time of day and weather are never advanced incrementally, so two front ends at the same tick and seed agree. The flooded road uses seed 42. A region uses `region.id.seed`. | `clock.rs`, `Valley::clock`, `Simulation::clock` |
| Resident decisions | `Routine::decide` is the only place a goal is chosen. It runs once per simulation second and reads needs, supplies, traits, memories, bonds and the clock. Both `Game` (the potter) and `Simulation` (every resident) call it. | `routine.rs` |
| Resident identity | `Simulation` copies each `elnath_core::Resident` from the bundle and never edits it. `Simulation::restore` rejects a checkpoint whose profile, home or workplace differs from the bundle. | `simulation.rs` |
| ECS state | `Game` wraps a `bevy_app::App`. Resources `Map`, `Valley` and `Travel` hold flooded-road state. `Simulation` is a plain struct with no ECS world. | `lib.rs`, `simulation.rs` |
| Saves | `Journal` is the only type that touches the flooded-road save file. It appends one row per command, replays on open and compares a digest per row. Limits: 2048 commands, 512 KiB, one process per file. The clock and the potter's routine are derived on replay and are not in the file. | `journal.rs` |
| Region checkpoints | `Simulation::save` returns bytes; the caller stores them. `Simulation::restore` checks the digest, schema 3, the region hash, the clock against `WorldClock::at`, and every bond and memory against the population. It is not behind `Journal`. | `simulation.rs` |
| Content | `content/valley.json` is compiled into the sim and validated by `ValleyMap::parse` at `Game::new`. | `lib.rs`, `crates/elnath_core/src/lib.rs` |
| Generation | `generate(RegionId)` is the only entry that builds a bundle. Output is a `WorldBundle` carrying its own digest. Same ID gives the same bundle. | `crates/elnath_worldgen/src/lib.rs` |
| Client | Bevy accumulates time at 60 Hz. `sample` buffers jump and interaction edges. `advance` submits one intent through `RegionJournal` per fixed tick and snapshots capsule positions. `interpolate` uses the remaining fraction before `follow` moves the camera. Facing follows horizontal displacement. | `crates/elnath_client/src/main.rs`, `live.rs` |
| Region session | The in-memory journal stores the first tick of each run of identical inputs. The replay test compares digests from the same bundle. No region file or terminal save conversion. Building clearance filters player input only. Residents follow straight routes through lot geometry. | `crates/elnath_client/src/live.rs` |
| Terminal | `elnath` reads stdin and writes stdout. It holds no rules beyond confirmation prompts and fixed NPC lines. | `crates/elnath_sim/src/main.rs` |

### Living simulation constants

| Constant | Value | Where |
|---|---|---|
| Day length | 240 s, 14400 region ticks | `DAY_SECONDS` |
| Weather period | 30 s, severity moves at most one step | `WEATHER_PERIOD_SECONDS` |
| Need cap | 12 per goal | `NEED_CAP` |
| Activity length | 5 s at the destination | `ACTIVITY_SECONDS` |
| Friendship | 10 s together at the plaza | `FRIEND_SECONDS` |
| Bonds per resident | 16 | `MAX_BONDS` |
| Memories per resident | newest 32 | `MAX_EPISODES` |
| Checkpoint schema | 3 | `CHECKPOINT_SCHEMA` |

Reference decision: the scoring is a hand-written utility table over five goals. This follows the NPC row of the `OSS_LANDSCAPE.md` adoption matrix (individual state, sparse relationships, event memories, utility decisions). GOAP, behaviour trees and model-driven decisions stay deferred. No dependency was added. Neighborly was not read for this change.

Known defect fixed in this change: `Terrain::walk` rounded the capsule centre to the nearest millimetre. A centre rounded down sat inside the character controller's skin and every later sweep returned zero motion, so a walker on flat ground stopped for good. Height now rounds up. `walkers_cross_flat_ground_without_sticking` covers it.

## Open-source integration decisions

Versions are the exact `=` pins in the crate manifests. Licences are the `license` field of each crate's manifest in the local cargo registry, read on 2026-12-17 JST. `SPEC.md` allows MIT, Apache-2.0, BSD, Zlib and PostgreSQL licences only.

| Crate | Pin | Declared licence | Used by | Decision |
|---|---|---|---|---|
| `bevy` | 0.20.1 | MIT OR Apache-2.0 | `elnath_client` | Full engine in the client only: window, renderer, assets, schedules. |
| `bevy_ecs`, `bevy_app` | 0.20.1 | MIT OR Apache-2.0 | `elnath_sim` | The sim takes only these two, `default-features = false` with `std`. It gets ECS storage and `FixedUpdate` without a renderer or window. |
| `bevy_rapier3d` | 0.37.0 | Apache-2.0 | `elnath_sim` | `default-features = false`, features `dim3` and `enhanced-determinism`. Two uses: `Collider::ball` bounds the flooded-road `move`, and `KinematicCharacterController::move_shape` sweeps capsules against a heightfield and four walls in `Terrain::walk`. No Rapier plugin or physics step runs. |
| `symbios-ground` | 0.4.2 | MIT | `elnath_worldgen` | `HeightMap`, `ThermalErosion` and `SplatMapper` produce eroded heights and biome weights (`crates/elnath_worldgen/src/terrain.rs`, `lib.rs`). |
| `symbios-shape` | 0.5.0 | MIT | `elnath_worldgen` | Shape grammar `Interpreter` derives each building's volumes (`grammar` in `settlement.rs`). |
| `ghx_proc_gen` | 0.10.0 | MIT OR Apache-2.0 | `elnath_worldgen` | Wave-function-collapse solver lays out the lot kinds under adjacency rules (`layout` in `settlement.rs`). |
| `bevy_symbios_ground` | 0.8.0 | MIT | `elnath_client` | `default-features = false`. `HeightMapMeshBuilder` turns region heights into the terrain mesh (`setup`). |
| `bevy_vrm1` | 0.11.1 | MIT OR Apache-2.0 | `elnath_client` | `Wardrobe::dress` loads the MIT traveler and idle clip. MToon reads the painted UVs, signed-distance shading shift, hair matcap and world-space outline. Procedural meshes remain the missing-file fallback. |

Other direct dependencies:

| Crate | Pin | Declared licence | Used by | Use |
|---|---|---|---|---|
| `noise` | 0.9.0 | Apache-2.0/MIT | `elnath_worldgen` | Base terrain noise |
| `image` | 0.25.10 | MIT OR Apache-2.0 | `elnath_client` | Embedded paint and HUD PNGs, mip generation and smoke capture verification |
| `blake3` | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | `elnath_core` | `digest` |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | core, sim | Wire and save formats |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | core, sim, worldgen | Wire and save formats |

Named in `SPEC.md`, not in any manifest: `lightyear`, `bevy_replicon`, PostgreSQL, an audio crate.

## Preview art

`paint::register` decodes the [original MIT sheets](../assets/textures/README.md) once. World-space projection keeps the scale constant across lots. The water normal and foam channels are linear. Crossed foliage cards use the same alpha cutoff for color and shadow depth. `hud::refresh` reads the simulation clock and the closest resident within 8 m. E greets a new contact or helps a known one within 2 m. The bond shows the resident’s recorded greetings and favours for actor 0. `scenery::lighting` updates the directional light, ambient light and fog on phase or weather changes. The painted sky and terrain read the same fog uniform in `forward.wesl`.

The simulation and client row in the OSS adoption matrix favours one authority. Stage 5A reuses Bevy fixed schedules, the existing Rapier controller and the VRM hierarchy. No new dependency. `fixed_ticks_buffer_jump_interpolate_every_root_and_replay` checks motion and replay. `plaza_visitor_is_greeted_then_helped_once_per_press` checks interaction. `phase_and_weather_change_sky_and_sunlight` covers all 20 lighting combinations.

Retain the existing VRM pipeline. [bevy_human 0.5.0](https://docs.rs/bevy_human/0.5.0/bevy_human/) targets Bevy 0.20, but its default IPS feature links MPL-2.0. Disabling it still leaves external packs and a separate animation library for rigged recipes. No packs were imported or compiled.

## Open issues

| Issue | Evidence | Owner action needed |
|---|---|---|
| Licences outside the SPEC list | `README.md` names Unicode-3.0, ISC and Boost Software License 1.0 in the lockfile. Not re-audited here. | Decide before distributing the client. |
| No full licence audit | Only the direct dependencies above were read. The other lockfile packages were not checked. | Add a licence gate (for example `cargo-deny`) if wanted. |
| Advisories in `Cargo.lock` | OSV query made for the previous revision of this file (633 registry packages), not repeated in this change; `heapless 0.8.0`, `paste 1.0.15` and `ttf-parser 0.25.1` are still in the lockfile: `heapless 0.8.0` (RUSTSEC-2026-0574 to -0582, unsound, fixed in 0.9.4, reached from `elnath_sim` through `rapier3d 0.36.1` → `parry3d 0.31.1` → `rstar 0.13.1`); `paste 1.0.15` (RUSTSEC-2024-0436, unmaintained, through `bevy_vrm1`); `ttf-parser 0.25.1` (RUSTSEC-2026-0192, unmaintained). | The CI OSV job has no ignore list, so it is expected to fail until these are upgraded or an `osv-scanner.toml` with reviewed exceptions is added. |
| Minimum toolchain untested | `rust-version` is 1.97.1. Local runs and CI use 1.100.1. | Add a 1.97.1 job if the minimum matters. |
| Client outside CI | CI builds and tests the three headless crates only. Nothing checks the client on a runner. Local Windows checks include a hidden Vulkan capture. | Add a client check job if wanted (needs Linux system packages for windowing and audio). |

## Gates

`.github/workflows/ci.yml` runs on every push and pull request:

| Job | Commands |
|---|---|
| `rust` | `cargo fmt --all -- --check`; `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings`; `cargo test --locked` on the same three crates |
| `architecture-map` | `python3 -I -B tools/generate_architecture_map.py --check`; `python3 -I -B tools/test_architecture_map.py` |
| `osv` | `google/osv-scanner-action` v2.8.0 on `Cargo.lock` |

Actions are pinned to commit SHAs. The workflow token is read-only. The workflow has not run on GitHub yet.

## Architecture map

`tools/generate_architecture_map.py` writes `docs/ARCHITECTURE_MAP.md` from the manifests and Rust sources. Python standard library only. Output is deterministic.

| Task | Command |
|---|---|
| Regenerate | `python -I -B tools/generate_architecture_map.py` |
| Check it is current | `python -I -B tools/generate_architecture_map.py --check` (exit 1 and a diff if stale) |
| Test the generator | `python -I -B tools/test_architecture_map.py` |

Limits: the generator matches text, not types. It resolves calls by name, so a method name shared by two types is left unresolved rather than guessed (example: `Journal::play` shows no test callers because a test helper is also named `play`). Macro-generated code and trait dispatch are not followed.
