# Elnath feature catalog

Scope: what a player or the world generator can do in this workspace today, who calls it, and what proves it.
Line numbers are for commit `898058a`. `docs/ARCHITECTURE_MAP.md` holds the generated call paths.

## Status rules

| Status | Meaning |
|---|---|
| **Live & Wired** | A shipped binary reaches the code, and a test that passed in the run below exercises that same path. |
| Wired, untested | A shipped binary reaches the code. No test covers it. |
| Tests only | Tests call it. No binary does. |
| Not built | Named in `SPEC.md` or `README.md`. No code in `crates/`. |

## Evidence run

Run on 2026-12-17 JST, Windows 11, cargo 1.100.1, sources at `898058a`.

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings` | exit 0 |
| `cargo test --locked -p elnath_core -p elnath_sim -p elnath_worldgen` | exit 0, 21 passed, 0 failed |
| `cargo check --locked -p elnath_client` | exit 0 |

Not run: the desktop client was never launched. Nothing was run on Linux or macOS. The pinned minimum toolchain 1.97.1 was not tested.

Test files: `crates/elnath_sim/tests/expedition.rs` (16 tests, called `expedition.rs` below), `crates/elnath_worldgen/tests/regions.rs` (3 tests, `regions.rs`), one unit test each in `crates/elnath_core/src/lib.rs:148` and `crates/elnath_sim/src/lib.rs:414`.

## Player features: the flooded road (`elnath` binary)

Every command below enters through one path:

`main` (`crates/elnath_sim/src/main.rs:143`) → `parse` (`main.rs:108`) → `Journal::play` (`crates/elnath_sim/src/journal.rs:92`) → `Journal::evaluate` (`journal.rs:80`) → `Game::submit` (`crates/elnath_sim/src/lib.rs:221`) → `Game::apply` (`lib.rs:230`).

The "Terminal test" column names tests that spawn the real `elnath` binary and type commands. The other tests call `Game::submit` or `Journal::play` directly.

| Feature | Commands | Handler | Evidence | Status |
|---|---|---|---|---|
| Join the expedition, pack the cache | `join`, `cache` | `Game::apply` arms `Join`, `Cache` | Terminal test `expedition.rs:272` | **Live & Wired** |
| Ridge route and bridge repair | `ridge`, `pickup`, `home`, `deliver` | `Game::apply` arms `Ridge`, `Pickup`, `Home`, `Deliver` | `expedition.rs:30`, terminal `:272` | **Live & Wired** |
| Seal craft and handoff to the other player | `craft`, `offer`, `take` | `Game::apply` arms `Craft`, `Offer`, `Take` | `expedition.rs:57`, terminal `:291` | **Live & Wired** |
| Offer expiry at 900 ticks | none (time passes) | `OFFER_TICKS` in `lib.rs`, checked in `step` (`lib.rs:132`) | `expedition.rs:122` | **Live & Wired** |
| Withdraw an offer | `cancel` | `Game::apply` arm `Cancel` | No test types or submits `cancel` | Wired, untested |
| Ford crossing with tide, late entry and surge sweep-back | `ford`, `wade`, `ebb`, `wait N` | `Game::apply` arms `Ford`, `Wade`, `Wait`; `Game::until_ebb` (`lib.rs:184`); `Game::advance` (`lib.rs:196`) | `expedition.rs:86`, terminal `:291` | **Live & Wired** |
| One crate, one carrier | `pickup` | `Valley::pickup_intent` (`lib.rs:80`), `Game::apply` arm `Pickup` | `expedition.rs:102` | **Live & Wired** |
| Release the crate back to the depot | `release`, then `release ID` | Preview in `main.rs:188`; `Game::apply` arm `Release` | `expedition.rs:312`, `:341`, `:379`, terminal `:397` | **Live & Wired** |
| Potter goal and one remembered delivery per player | `potter` | `Valley::potter` (`lib.rs:91`), `Valley::memory` (`lib.rs:108`) | `expedition.rs:449` (covers restart) | **Live & Wired** |
| Apprentice hint | `apprentice` | Fixed line printed in `main.rs:175` | No test types `apprentice` | Wired, untested |
| Far-bank inspection | `cross`, `inspect`, `check`, `file` | `Game::apply` arms `Cross`, `Inspect`, `Check`, `File` | `expedition.rs:30`, terminal `:272` | **Live & Wired** |
| Bounded free movement | `move X Y Z` (mm) | `Game::apply` arm `Move`; Rapier `Collider::ball` (`lib.rs:165`), `contains_local_point` (`lib.rs:258`) | `expedition.rs:421`; wire format `crates/elnath_core/src/lib.rs:148` | **Live & Wired** through `Journal::play`. No terminal test types `move`. |
| Status board | `board`, empty line | `board` (`main.rs:8`) | Printed every turn in terminal tests `:272`, `:291`, `:397` | **Live & Wired** |
| Two players at one terminal | `switch` | `Actor::other` (`crates/elnath_core/src/lib.rs:65`), called at `main.rs:171` | Terminal `expedition.rs:291` | **Live & Wired** |
| Autosave and resume | every turn; save path is argv 1, default `valley.save` | `Journal::open` (`journal.rs:34`), `Journal::play` (`journal.rs:92`) | `expedition.rs:184`, `:449` | **Live & Wired** |
| Save tamper and torn-write rejection | on load | `Journal::open` replay digest check (`journal.rs:75`), size and line checks (`journal.rs:47`) | `expedition.rs:232` | **Live & Wired** |
| Duplicate command replay | none from the terminal | `Game::retry` (`lib.rs:212`), `Game::submit` (`lib.rs:221`) | `expedition.rs:138`, `:184` | **Live & Wired** in code. The terminal cannot send a duplicate ID, because `Journal::play` assigns a fresh one each turn. Only tests produce duplicates. |
| Valley content validation | at start | `ValleyMap::parse` (`crates/elnath_core/src/lib.rs:35`), called by `Game::new` (`lib.rs:156`) on embedded `content/valley.json` | Unit test `crates/elnath_sim/src/lib.rs:414` | **Live & Wired** |

Save limits, from `journal.rs:9-10`: 2048 commands and 512 KiB per save file. One process per save file (`try_lock`, `journal.rs:44`).

## World features (`elnath_worldgen`, `elnath_client`)

| Feature | Entry | Callers | Evidence | Status |
|---|---|---|---|---|
| Region bundle as JSON on stdout: `elnath_worldgen SEED [X Z]` | `main` (`crates/elnath_worldgen/src/main.rs:4`) | → `generate` (`crates/elnath_worldgen/src/lib.rs:40`) | `regions.rs:12` spawns the binary and compares it with the library | **Live & Wired** |
| Terrain heights, erosion and biome weights | `elevation` (`lib.rs:16`), splat weights (`lib.rs:42`) | `generate` | `regions.rs:36` (adjacent regions match on both axes) | **Live & Wired** |
| Settlement lots and residents | `settlement::place` (`crates/elnath_worldgen/src/settlement.rs:22`) | `generate` | `regions.rs:50` | **Live & Wired** |
| Bundle digest | `WorldBundle::new` (`crates/elnath_core/src/region.rs:121`) | `generate` | `regions.rs:12` | **Live & Wired** |
| Bundle digest verification | `WorldBundle::verify` (`region.rs:130`) | `regions.rs:12` only | Same test | Tests only. No binary verifies a bundle it reads. |
| Seed 42 village preview, Region v2 | `setup` | `scenery::spawn`, `garden::plant` | Hidden Vulkan smoke renders settlement layers, roads, plaza, terrain and planting. `water_uses_wet_elevation_and_skips_dry_cells` checks the surface mesh separately. | **Live & Wired** |
| Cel-shaded village and plaza water | `paint::register`, `setup` | `scenery::spawn`, `garden::plant`, `follow` | Hidden Vulkan capture at 1280?720 shows the plaza pool, three travelers, foliage, rooflines and distant ridges. `shared_meshes_have_finite_unit_normals_and_complete_colors` checks mesh data. The coast uses the same shader but is outside the starting view. | **Live & Wired** |
| Resident profile within 8 m | `setup` | `visit`, `hud::refresh` | `preview_spawns_on_clear_ground_with_a_nearby_resident` checks the generated name, both traits, daily goal and memory. The hidden capture also shows motivation. | **Live & Wired** |
| Walk, orbit and zoom | `Actions::read` | `walk`, `follow` | `movement_is_normalized_and_opposites_cancel` covers input only. No interactive playtest. | Wired, untested end to end |
| VRM 1.0 avatars and VRMA idle | `avatar::register` | `Wardrobe::dress`, `resident_colors`, `smoke::capture` | Hidden Vulkan smoke at 1280x720 with the [original fixture](../assets/avatars/README.md). 17 initialized with gaze, 17 spring roots and 17 active animation players. | **Live & Wired** |

Client evidence supplements the historical run above. Run `cargo test -p elnath_client` and `cargo run --locked -p elnath_client -- --smoke target/vrm-smoke` from the workspace root. The smoke requires a desktop and GPU. It does not test replay or save compatibility.

## Gaps

| Gap | Detail |
|---|---|
| Generated regions are not playable | `elnath` uses the fixed `content/valley.json`. It never calls `elnath_worldgen`. |
| Preview is fixed | `elnath_client` shows one hard-coded region. The player and residents move locally. No simulation or save is attached. |
| No networking | One process, one terminal, two players by `switch`. `lightyear` and `bevy_replicon` from `SPEC.md` are not dependencies. |
| No database | Saves are local journal files. PostgreSQL from `SPEC.md` is not wired. |
| No audio, no combat | No code. |
| NPC lines are fixed text | Potter and apprentice lines are string literals. |
| `cancel` and `apprentice` | Reachable from the terminal, covered by no test. |
| `move` from the terminal | `parse` handles it; no terminal test types it. |
| Client outside CI | `.github/workflows/ci.yml` does not build or test `elnath_client`. |
| Platforms | Only Windows was run locally. CI targets Ubuntu and has not run yet. |

## Updating this file

Change a row when its caller or its test changes. Run `python -I -B tools/generate_architecture_map.py` and take callers from the new map. Set **Live & Wired** only after the test named in the row passes on the commit being described.
