# Elnath systems

Scope: which crate owns what, where the boundaries are, and which open-source crates are integrated and why.
Line numbers are for commit `898058a`. Call paths are in `docs/ARCHITECTURE_MAP.md`. Feature status is in `docs/FEATURE_CATALOG.md`.

## Crate ownership

| Crate | Kind | Owns | Must not contain |
|---|---|---|---|
| `elnath_core` | library | Wire types (`Command`, `Intent`, `Outcome`, `Actor`), `digest` (BLAKE3 over canonical JSON, `crates/elnath_core/src/lib.rs:11`), `ValleyMap` and its validation (`lib.rs:35`), region schema and `WorldBundle` (`crates/elnath_core/src/region.rs`) | Bevy, physics, file or network I/O, generation |
| `elnath_sim` | library and binary `elnath` | Expedition rules (`Game`, `Valley`, `Player`), the fixed-tick schedule, the save journal, the terminal front end | Rendering, windowing, terrain generation |
| `elnath_worldgen` | library and binary `elnath_worldgen` | Region generation: heights, erosion, biome weights, settlement lots and residents | Game rules, rendering, save files |
| `elnath_client` | binary | Desktop preview, Region v2 scenery, VRM/VRMA presentation, HUD and camera input | Game rules, generation logic, save files |

Dependency direction, from the crate manifests:

```text
elnath_client → elnath_worldgen → elnath_core
elnath_client → elnath_core
elnath_sim    → elnath_core
```

`elnath_sim` and `elnath_worldgen` do not depend on each other. `elnath_client` does not depend on `elnath_sim`.

`Cargo.toml` `default-members` are the three headless crates. A bare `cargo build` or `cargo test` skips `elnath_client`.

## Implementation boundaries

| Boundary | Rule in the code | Where |
|---|---|---|
| Commands | All game state changes go through `Game::submit` with a `Command` from `elnath_core`. `Game::apply` is private. | `crates/elnath_sim/src/lib.rs:221`, `:230` |
| Time | State advances only when `Game::advance` runs the `FixedUpdate` schedule, which runs `step`. No wall clock is read. | `lib.rs:196`, `:203`, `:132` |
| ECS state | `Game` wraps a `bevy_app::App`. Resources `Map`, `Valley` and `Travel` hold all sim state. | `lib.rs:156` |
| Saves | `Journal` is the only type that touches the save file. It appends one row per command, replays on open and compares a digest per row. Limits: 2048 commands, 512 KiB, one process per file. | `crates/elnath_sim/src/journal.rs:9`, `:34`, `:92` |
| Content | `content/valley.json` is compiled into the sim and validated by `ValleyMap::parse` at `Game::new`. | `lib.rs:156`, `crates/elnath_core/src/lib.rs:35` |
| Generation | `generate(RegionId)` is the only public entry. Output is a `WorldBundle` carrying its own digest. Same ID gives the same bundle. | `crates/elnath_worldgen/src/lib.rs:40` |
| Preview | The client calls `generate` once at startup. Local movement, gaze, spring bones and animation never reach the journal. | `crates/elnath_client/src/main.rs, setup` |
| Terminal | `elnath` reads stdin and writes stdout. It holds no rules beyond confirmation prompts and fixed NPC lines. | `crates/elnath_sim/src/main.rs:143` |

## Open-source integration decisions

Versions are the exact `=` pins in the crate manifests. Licences are the `license` field of each crate's manifest in the local cargo registry, read on 2026-12-17 JST. `SPEC.md` allows MIT, Apache-2.0, BSD, Zlib and PostgreSQL licences only.

| Crate | Pin | Declared licence | Used by | Decision |
|---|---|---|---|---|
| `bevy` | 0.20.1 | MIT OR Apache-2.0 | `elnath_client` | Client window, renderer, assets, schedules and native ButtonInput. `paint::register` embeds the client?s `world.wgsl` and `forward.wesl` adapter. Bevy supplies the view, time, forward vertex stage and shadow atlas. `scenery::spawn` draws generated paving, building layers, a sky dome and a walkable ornamental pool. `garden::plant` reuses shared canopy and blade meshes and interpolates signed coastal depths on the terrain triangulation. No extra foliage or shader dependency. |
| `bevy_ecs`, `bevy_app` | 0.20.1 | MIT OR Apache-2.0 | `elnath_sim` | The sim takes only these two, `default-features = false` with `std`. It gets ECS storage and `FixedUpdate` without a renderer or window. |
| `bevy_rapier3d` | 0.37.0 | Apache-2.0 | `elnath_sim` | `default-features = false`, features `dim3` and `enhanced-determinism`. Current use is one shape query: `Collider::ball` bounds `move` (`lib.rs:165`, `:258`). No Rapier plugin or physics step runs. |
| `symbios-ground` | 0.4.2 | MIT | `elnath_worldgen` | `HeightMap`, `ThermalErosion` and `SplatMapper` produce eroded heights and biome weights (`crates/elnath_worldgen/src/lib.rs:16`, `:33`, `:42`). |
| `symbios-shape` | 0.5.0 | MIT | `elnath_worldgen` | Shape grammar `Interpreter` derives each settlement lot (`crates/elnath_worldgen/src/settlement.rs:60`, `:87`). |
| `ghx_proc_gen` | 0.10.0 | MIT OR Apache-2.0 | `elnath_worldgen` | Wave-function-collapse solver lays out the lot grid under adjacency rules (`settlement.rs:52`, `:58`). |
| `bevy_symbios_ground` | 0.8.0 | MIT | `elnath_client` | `default-features = false`. `HeightMapMeshBuilder` turns region heights into the terrain mesh (`crates/elnath_client/src/scenery.rs, spawn`). |
| `bevy_vrm1` | 0.11.1 | MIT OR Apache-2.0 | `elnath_client` | `avatar::register` defines local asset roots. `Wardrobe::dress` attaches a VRM and child VRMA to each actor. `VrmPlugin` imports MToon outlines, bone gaze and springs. `VrmaPlugin` retargets the clip and `LoadedVrma` starts looping it. A missing file uses the public model or the procedural fallback. |

Other direct dependencies:

| Crate | Pin | Declared licence | Used by | Use |
|---|---|---|---|---|
| `noise` | 0.9.0 | Apache-2.0/MIT | `elnath_worldgen` | Perlin base terrain (`lib.rs:17`) |
| `blake3` | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | `elnath_core` | `digest` |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | core, sim | Wire and save formats |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | core, sim, worldgen | Wire and save formats |

Named in `SPEC.md`, not in any manifest: `lightyear`, `bevy_replicon`, PostgreSQL, an audio crate.

The distant ridges are sky art. They have no collision. The pool uses a radial color profile and leaves the plaza walkable. Only coastal water samples the generated height field. Both surfaces animate from render time. The opening view places one resident at the plaza for the local preview. These choices do not alter the region, simulation or journal.

### Client verification

On Windows, `cargo metadata --locked --format-version 1` resolved 608 registry packages reachable from `elnath_client` across targets. Their declared license expressions contained no MPL or mandatory copyleft. Both versions of `r-efi` offer MIT or Apache-2.0 alongside optional LGPL. The manifest and lockfile are unchanged. This check does not clear the distribution review below.

The [MIT fixture](../assets/avatars/README.md) exercises the same asset server and runtime as a local override. The hidden Vulkan run waits for VRM initialization and requested VRMA playback before PNG readback. This verifies component binding and active animation players. Spring movement, gaze quality and production avatar compatibility still need visual playtesting.

## Open issues

| Issue | Evidence | Owner action needed |
|---|---|---|
| Other licences outside the SPEC list | `README.md:66` names Unicode-3.0, ISC and Boost Software License 1.0 in the lockfile. Confirmed by the client metadata check. | Same review. |
| No full licence audit | Declared licenses in the client closure were checked. Bundled third-party files and non-client packages still need review. | Add a licence gate (for example `cargo-deny`) if wanted. |
| Advisories in `Cargo.lock` | OSV query on 2026-12-17 JST over 633 registry packages: `heapless 0.8.0` (RUSTSEC-2026-0574 to -0582, unsound, fixed in 0.9.4, reached from `elnath_sim` through `rapier3d 0.36.1` → `parry3d 0.31.1` → `rstar 0.13.1`); `paste 1.0.15` (RUSTSEC-2024-0436, unmaintained, through `bevy_vrm1`); `ttf-parser 0.25.1` (RUSTSEC-2026-0192, unmaintained). | The CI OSV job has no ignore list, so it is expected to fail until these are upgraded or an `osv-scanner.toml` with reviewed exceptions is added. |
| Minimum toolchain untested | `rust-version` is 1.97.1. Local runs and CI use 1.100.1. | Add a 1.97.1 job if the minimum matters. |
| Client outside CI | CI builds and tests the three headless crates only. `cargo check -p elnath_client` passed locally on Windows; nothing checks it on a runner. | Add a client check job if wanted (needs Linux system packages for windowing and audio). |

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
