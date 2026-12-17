# Elnath feature catalog

Scope: what a player or the world generator can do in this workspace today, who calls it, and what proves it.
Code is named by function and tests by test name. `docs/ARCHITECTURE_MAP.md` holds the generated `file:line` for each.

Stage names used here: **Stage 2** is generated regions (terrain, water, settlement, residents), the continuous 3D region simulation and the walkable desktop client. **Stage 3B** is the living simulation: world clock, weather, resident commutes, plaza gatherings, bonds and memories.

## Status rules

| Status | Meaning |
|---|---|
| **Live & Wired** | A shipped binary reaches the code, and a test that passed in the run below exercises that same path. |
| Wired, not re-run | A shipped binary reaches the code and a test exists. That test was not run in the run below. |
| Wired, untested | A shipped binary reaches the code. No test covers it. |
| Tests only | Tests or an example call it. No shipped binary does. |
| Not built | Named in `SPEC.md` or `README.md`. No code in `crates/`. |

## Evidence run

Run on 2026-12-17 JST, Windows 11, cargo 1.100.1, on the working tree of the commit that adds this text.

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings` | exit 0 |
| `cargo test --locked -p elnath_core -p elnath_sim -p elnath_worldgen` | exit 0, 48 passed, 0 failed |
| `target/release/examples/bench_sim.exe --actors 16 --npcs 32 --ticks 240` (release build, three runs) | exit 0, 734 to 889 ticks per second |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 |

Not run: `elnath_client` was not built, tested or launched, so no GPU run and no human playtest. Nothing was run on Linux or macOS. The pinned minimum toolchain 1.97.1 was not tested.

Test files: `crates/elnath_sim/tests/expedition.rs` (16 tests), `crates/elnath_sim/tests/region_sim.rs` (12 tests), `crates/elnath_sim/tests/worldgen_sim.rs` (1 test), `crates/elnath_worldgen/tests/regions.rs` (5 tests). Unit tests: `elnath_core` 1, `elnath_sim` 12 (`clock.rs` 2, `routine.rs` 5, `simulation.rs` 4, `lib.rs` 1), `elnath_worldgen` 1, `elnath_client` 3.

## Player features: the flooded road (`elnath` binary)

Every command below enters through one path:

`main` → `parse` → `Journal::play` → `Journal::evaluate` → `Game::submit` → `Game::apply`.

"Terminal" tests spawn the real `elnath` binary and type commands. The other tests call `Game::submit` or `Journal::play` directly.

| Feature | Commands | Handler | Evidence | Status |
|---|---|---|---|---|
| Join the expedition, pack the cache | `join`, `cache` | `Game::apply` arms `Join`, `Cache` | Terminal `terminal_ridge_round_trip` | **Live & Wired** |
| Ridge route and bridge repair | `ridge`, `pickup`, `home`, `deliver` | `Game::apply` arms `Ridge`, `Pickup`, `Home`, `Deliver` | `ridge_repair_then_personal_inspection`, terminal `terminal_ridge_round_trip` | **Live & Wired** |
| Seal craft and handoff to the other player | `craft`, `offer`, `take` | `Game::apply` arms `Craft`, `Offer`, `Take` | `seal_handoff_and_ford_credit_both_characters`, terminal `terminal_ford_handoff_then_recover_from_surge` | **Live & Wired** |
| Offer expiry at 900 ticks | none (time passes) | `OFFER_TICKS`, checked in `step` | `offer_expires_on_tick_900` | **Live & Wired** |
| Withdraw an offer | `cancel` | `Game::apply` arm `Cancel` | No test types or submits `cancel` | Wired, untested |
| Ford crossing with tide, late entry and surge sweep-back | `ford`, `wade`, `ebb`, `wait N` | `Game::apply` arms `Ford`, `Wade`, `Wait`; `Game::until_ebb`; `Game::advance` | `entry_at_181_fails_then_ridge_earns_no_maker_credit`, terminal `terminal_ford_handoff_then_recover_from_surge` | **Live & Wired** |
| One crate, one carrier | `pickup` | `Valley::pickup_intent`, `Game::apply` arm `Pickup` | `simultaneous_claims_have_one_winner_and_only_their_trip_counts` | **Live & Wired** |
| Release the crate back to the depot | `release`, then `release ID` | Preview in `main`; `Game::apply` arm `Release` | `release_ends_only_the_carriers_trip_and_keeps_their_seal_spent`, `same_carrier_on_new_trip_rejects_old_delivery_and_release_even_after_restart`, `repeated_releases_leave_both_players_a_way_back`, terminal `terminal_release_preview_is_read_only_and_waiting_ford_runner_keeps_the_stamp` | **Live & Wired** |
| Potter goal, current activity and one remembered delivery per player | `potter` | `Valley::potter`, `Valley::memory`, `Routine::decide`, `Goal::activity` | `potter_changes_goal_and_remembers_one_delivery_after_restart`; terminal `terminal_ridge_round_trip` reads "The potter is " after a restart | **Live & Wired** |
| Day, time of day and weather on the board | `board`, empty line | `Valley::clock` → `WorldClock::at_second(42, tick / 30)`, printed by `board` | Terminal `terminal_ridge_round_trip` reads `Day 1   Dawn   `; `the_flooded_road_shares_the_world_clock` | **Live & Wired**. The weather word on the board is printed but no terminal test asserts which one. |
| Weather and time of day change the potter's choice | none (time passes) | `step` → `Routine::decide` with the valley clock | Unit tests in `routine.rs` cover the scoring. No terminal test shows the potter's activity changing with weather. | Wired, untested at the terminal |
| Apprentice hint | `apprentice` | Fixed line printed in `main` | No test types `apprentice` | Wired, untested |
| Far-bank inspection | `cross`, `inspect`, `check`, `file` | `Game::apply` arms `Cross`, `Inspect`, `Check`, `File` | `ridge_repair_then_personal_inspection`, terminal `terminal_ridge_round_trip` | **Live & Wired** |
| Bounded free movement | `move X Y Z` (mm) | `Game::apply` arm `Move`; `Collider::ball` with `contains_local_point` | `movement_is_bounded_actor_scoped_and_replayed`; wire format unit test in `elnath_core` | **Live & Wired** through `Journal::play`. No terminal test types `move`. |
| Status board | `board`, empty line | `board` | Printed every turn in the three terminal tests | **Live & Wired** |
| Two players at one terminal | `switch` | `Actor::other` | Terminal `terminal_ford_handoff_then_recover_from_surge` | **Live & Wired** |
| Autosave and resume | every turn; save path is argv 1, default `valley.save` | `Journal::open`, `Journal::play` | `replay_across_pickup_and_lost_delivery_reply`, `potter_changes_goal_and_remembers_one_delivery_after_restart` | **Live & Wired** |
| Save tamper and torn-write rejection | on load | `Journal::open` replay digest, size and line checks | `replay_fails_closed_on_modified_or_torn_records` | **Live & Wired** |
| Duplicate command replay | none from the terminal | `Game::retry`, `Game::submit` | `duplicates_are_actor_scoped_and_rejections_stay_rejected`, `replay_across_pickup_and_lost_delivery_reply` | **Live & Wired** in code. The terminal cannot send a duplicate ID, because `Journal::play` assigns a fresh one each turn. Only tests produce duplicates. |
| Valley content validation | at start | `ValleyMap::parse`, called by `Game::new` on embedded `content/valley.json` | Unit test in `crates/elnath_sim/src/lib.rs` | **Live & Wired** |

Save limits: 2048 commands and 512 KiB per save file. One process per save file.

Save compatibility: the flooded road keeps its 30 Hz tick (`EXPEDITION_TICKS_PER_SECOND`) after the region simulation moved to 60 Hz. The clock is computed from the tick and the potter's routine is not serialized, so the journal format and replay digests are unchanged. `replay_across_pickup_and_lost_delivery_reply` still matches its recorded digest.

## Living region simulation (`elnath_sim::Simulation`)

Callers: `crates/elnath_sim/tests/region_sim.rs`, `crates/elnath_sim/tests/worldgen_sim.rs`, unit tests in `simulation.rs`, and `crates/elnath_sim/examples/bench_sim.rs`. One `Simulation::step` is one 60 Hz tick. No shipped binary constructs a `Simulation`: `elnath` runs the flooded road, and `elnath_client` does not depend on `elnath_sim`. Every row here is therefore **Tests only**.

| Feature | Entry | Evidence | Limits |
|---|---|---|---|
| Continuous 3D movement: walk, climb, jump, land, stop at region walls | `Simulation::step` → `Terrain::walk` (Rapier kinematic capsule) | `climb_jump_land_and_stop_at_walls` (75 mm per tick limit, jump apex 0.95–1.15 m), `walkers_cross_flat_ground_without_sticking`, `residents_walk_the_same_distance_every_second` | Characters pass through buildings and each other. |
| Atomic frames, greet and help within 2 m | `Simulation::step` with `RegionIntent` | `invalid_frames_are_atomic_and_help_requires_proximity` | One bad action rejects the whole frame. |
| World clock: day counter and Dawn, Morning, Midday, Dusk, Night | `WorldClock::at(seed, tick)`, read by `Simulation::clock` | `clock_advances_with_ticks_and_matches_the_pure_function`, `clock.rs` unit tests | A day is 240 s (14,400 ticks): Dawn 0–60 s, Morning 60–105, Midday 105–150, Dusk 150–190, Night 190–240. |
| Weather: Clear, Breeze, Rain, Storm | `WorldClock::at`, seeded by `region.id.seed` | Same tests; `storms_send_every_resident_indoors` searches seeds for a storm | Changes every 30 s by at most one step. Weather has no effect on terrain, water or player movement. |
| Time of day steers residents: gather at dawn, work in the morning and at midday, socialize at dusk, rest at night | `Routine::decide` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza`, `routine.rs` unit tests | Morning and Midday score identically. Needs still compete, so a resident can do something else. |
| Storm shelter | `Routine::decide`, `Simulation::whereabouts` | `storms_send_every_resident_indoors` | A resident answering a player's greeting or help stays out. "Indoors" means standing at the home or workplace lot; there are no interiors. |
| Resident profile from the bundle: name, traits, history, daily drive, home, workplace | `Simulation::new` keeps `elnath_core::Resident` as `Resident::profile` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza` | History and daily drive are carried and checkpointed. Nothing reads them for decisions. The secondary trait adds a smaller score than the primary. |
| Commute between home and workplace | `Resident::destination`, `Simulation::whereabouts` | Same test | Straight-line walking, no pathfinding. |
| Generated region drives the simulation | `elnath_worldgen::generate` → `Simulation::new` → `Simulation::step` | `generated_residents_commute_shelter_and_replay_at_60_hz`: region seed 8 (0, 0), 9 residents, 14,400 ticks. Every resident reaches the workplace in working hours, is home at night, is indoors 15 s into the storm and remembers it. A second generated bundle reaches the same digest at tick 3,600. | One region and one seed. No players in the run. The second run covers 3,600 ticks, not the whole day. |
| Plaza gatherings | `Simulation::plaza`, ring of 8 standing points | Same test; `neighbour_bonds_and_memories_survive_a_checkpoint` | Pairing is by resident order, not by distance. |
| Bonds between residents | `Routine::chat` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Friends after 10 s together. 16 bonds per resident; when full, the weakest is replaced. |
| Relationships with players | `Greet`, `Help` → `Routine::meet` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `expedition_replays_potter_favours_once_per_delivery` | Keyed by actor slot. Slots must map to the same players after restore. |
| Episodic memories with day, time and weather | `Routine::episodes` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Events: met a player, helped by a player, befriended, sheltered from a storm, gathered at the plaza. Newest 32 kept. |
| Checkpoint save and restore | `Simulation::save`, `Simulation::restore` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `neighbour_bonds_and_memories_survive_a_checkpoint`, `restore_rejects_forged_clock_schema_lots_and_bonds`, `checkpoints_from_the_30_hz_schema_are_rejected` | Schema 3, 60 Hz ticks. Schema 2 (30 Hz) and earlier checkpoints are rejected, not migrated (`checkpoints_from_the_30_hz_schema_are_rejected`). The digest detects corruption, not forgery. |
| Personality, trade and purpose change choices | `Routine::decide` | `preferences_trade_and_purpose_each_change_the_choice`, `autonomous_resident_moves_and_completes_a_variety_of_goals` | |
| CPU benchmark | `examples/bench_sim.rs` | Release build, 16 players, 32 residents, 240 ticks at 60 Hz, three runs: 734, 889 and 859 ticks per second; p50 919, 810 and 820 µs; p95 3,118, 2,536 and 2,562 µs; p99 4,204, 2,964 and 2,841 µs. All three runs print the same digest. The 60 Hz budget is 16,667 µs per tick. | One machine, with two other cargo builds running. Not a regression gate. |

## World features (`elnath_worldgen`, `elnath_client`)

| Feature | Entry | Evidence | Status |
|---|---|---|---|
| Region bundle as JSON on stdout: `elnath_worldgen SEED [X Z]` | `main` → `generate` | `cli_matches_library_and_tampering_changes_digest` spawns the binary | **Live & Wired** |
| Terrain heights and biome weights that match across region borders | `elevation`, `generate` | `independent_regions_share_heights_and_biomes_on_both_axes`, `replay_after_neighbour_generation_keeps_the_same_digest` | **Live & Wired** |
| Water and scatter zones on the final terrain | `generate` | `water_and_scatter_follow_the_final_terrain` | **Live & Wired** |
| Graded settlement: lots, roads, plaza, building volumes | `settlement::grade`, `settlement::place` | `lots_are_grounded_populated_and_forbidden_neighbours_are_absent`, unit `rejects_flooded_and_steep_sites_before_grading` | **Live & Wired** |
| One resident per lot with name, two traits, history, daily drive, home and workplace | `seed_resident` | `lots_are_grounded_populated_and_forbidden_neighbours_are_absent` | **Live & Wired** |
| Bundle digest and verification | `WorldBundle::new`, `WorldBundle::verify` | `cli_matches_library_and_tampering_changes_digest`; `Simulation::new` and `Simulation::restore` call `verify` | Tests only. No shipped binary verifies a bundle it reads. |
| Desktop client: walk seed 42 region 0,0 with WASD, orbit Q/E, zoom Up/Down, chase camera | `elnath_client` `main` → `setup`, `walk`, `follow` | Unit tests `preview_spawns_on_clear_ground_with_a_nearby_resident`, `movement_is_normalized_and_opposites_cancel` | Wired, not re-run |
| Nearby-resident panel: name, job, goal, last memory | `hud::refresh` | `preview_spawns_on_clear_ground_with_a_nearby_resident` | Wired, not re-run |
| Residents pace near home and face a player within 5 m | `visit` | None found | Wired, untested. This is client-side animation, not the simulation. |
| Buildings, scenery, sky and avatars | `scenery::spawn`, `Avatars::dress` | None found | Wired, untested |
| Hidden smoke capture: `elnath_client --smoke DIR` | `smoke::Smoke` | Unit test `blank_frame_with_hud_fails` | Wired, not re-run |

## Gaps

| Gap | Detail |
|---|---|
| The living simulation has no player-facing caller | `Simulation` runs only in tests and the benchmark. `elnath_client` animates residents itself and shows no clock, weather, commute or bond. `elnath` shows the clock and the potter only. |
| Generated regions are not playable | `elnath` uses the fixed `content/valley.json`. `elnath_sim` depends on `elnath_worldgen` only as a dev-dependency. One test, `generated_residents_commute_shelter_and_replay_at_60_hz`, feeds a generated bundle into `Simulation`. No binary does. |
| Region simulation has no journal | `Simulation` takes per-tick inputs and saves checkpoints. It is not behind `Journal`, so there is no intent replay for it yet. |
| Weather is cosmetic outside resident choices | No rain on terrain, no effect on the tide or on player movement. |
| No interiors, pathfinding or collision with buildings | Residents walk straight lines and stand on lot bases. |
| No networking | One process. `lightyear` and `bevy_replicon` from `SPEC.md` are not dependencies. |
| No database | Saves are local files. PostgreSQL from `SPEC.md` is not wired. |
| No audio, no combat | No code. |
| NPC lines are fixed text | Potter and apprentice lines are string literals. Resident history and daily drive are data only. |
| `cancel`, `apprentice`, terminal `move` | Reachable from the terminal, typed by no test. |
| Client outside CI | `.github/workflows/ci.yml` does not build or test `elnath_client`. |
| Platforms | Only Windows was run locally. |

## Updating this file

Change a row when its caller or its test changes. Run `python -I -B tools/generate_architecture_map.py` and take callers from the new map. Set **Live & Wired** only after the test named in the row passes on the commit being described.
