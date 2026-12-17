# Elnath feature catalog

Scope: what a player or the world generator can do in this workspace today, who calls it, and what proves it.
Code is named by function and tests by test name. `docs/ARCHITECTURE_MAP.md` holds the generated `file:line` for each.

Stage names used here: **Stage 2** is generated regions (terrain, water, settlement, residents), the continuous 3D region simulation and the walkable desktop client. **Stage 3B** is the living simulation: world clock, weather, resident commutes, plaza gatherings, bonds and memories. **Stage 6A** is solid buildings, gathering, crafting with maker history, gifting and skills in the region simulation. **Stage 6B** brings these actions and their feedback to the desktop client. **Stage 9A** joins regions of one seed into one world in the simulation library: border crossing, dormant regions and a save without terrain.

## Status rules

| Status | Meaning |
|---|---|
| **Live & Wired** | A shipped binary reaches the code, and a test that passed in the run below exercises that same path. |
| Wired, not re-run | A shipped binary reaches the code and a test exists. That test was not run in the run below. |
| Wired, untested | A shipped binary reaches the code. No test covers it. |
| Tests only | Tests or an example call it. No shipped binary does. |
| Not built | Named in `SPEC.md` or `README.md`. No code in `crates/`. |

## Evidence run

Facial performance, 2026-12-18 JST on Windows 11. Both default and muted synthetic PCM hidden Vulkan runs on an RTX 2080 Ti decoded 1280?720 plaza and speaking portrait frames. Each reported 17 animated rigs with gaze and eight resolved weights apiece, 34 spring roots, 408 Silk meshes including 153 outlines, 17 face maps, 34 hair materials and 17 iris materials. The PCM playhead produced active vowels. The portrait uses a sustained text vowel. No human playtest or 1:1 visual parity claim.

The rebuilt `cargo test --workspace` run passed all 120 tests (24 client). Test names matched this checkout. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, the architecture map check and six generator tests passed.

Earlier Stage 9A run on 2026-12-17 JST, Windows 11, cargo 1.100.1.

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_net --all-targets -- -D warnings` | exit 0 |
| `cargo test --locked -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_net` | exit 0, 95 passed, 0 failed |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 |
| `python -I -B tools/test_architecture_map.py` | exit 0 |

The 95 include the 5 tests in `crates/elnath_sim/tests/atlas.rs`. `elnath_client` was not rebuilt or retested for the Stage 9A change, which does not touch it. An earlier Windows client run on 2026-12-17 JST passed `cargo test -p elnath_client` (14 tests) and the hidden 1280x720 Vulkan plaza capture. The capture logged 17 animated rigs, 34 spring roots and a nonzero grass readback. No human playtest. Nothing was run on Linux or macOS. The pinned minimum toolchain 1.97.1 was not tested.

Test files: `crates/elnath_sim/tests/crafting.rs` (6 tests), `expedition.rs` (16), `living.rs` (3), `region_sim.rs` (12), `worldgen_sim.rs` (1), `crates/elnath_worldgen/tests/regions.rs` (5), `crates/elnath_net/tests/convergence.rs` (1), `crates/elnath_net/tests/udp.rs` (1). Unit tests: `elnath_core` 6, `elnath_sim` 37, `elnath_worldgen` 1, `elnath_net` 1. These make up the 90 headless tests. The client was not rebuilt or retested for the commit that adds `elnath_net`.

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
| Day, time of day and weather on the board | `board`, empty line | `Valley::clock` → `WorldClock::at(42, tick)`, printed by `board` | Terminal `terminal_ridge_round_trip` reads `Day 1   Dawn   `; `the_flooded_road_shares_the_world_clock` | **Live & Wired**. The weather word on the board is printed but no terminal test asserts which one. |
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

Save compatibility: the clock is computed from the tick and the potter's routine is not serialized, so the journal format and replay digests are unchanged. `replay_across_pickup_and_lost_delivery_reply` still matches its recorded digest.

## Living region simulation (`elnath_sim::Simulation`)

Callers: `crates/elnath_sim/tests/region_sim.rs`, `crates/elnath_sim/tests/crafting.rs`, `crates/elnath_sim/tests/worldgen_sim.rs`, unit tests in `simulation.rs`, `obstacle.rs` and `craft.rs`, `crates/elnath_sim/examples/bench_sim.rs`, and `elnath_client` (`setup` constructs a `Simulation`, `advance` steps it with `Move`, `Greet`, `Help`, `Gather`, `Craft` and `Gift`). One `Simulation::step` is one 60 Hz tick. `elnath` runs the flooded road only. The client test `village_keys_gather_craft_gift_newest_and_replay` drives movement, gathering, crafting and gifting in seed 42 and compares replay digests.

| Feature | Entry | Evidence | Limits |
|---|---|---|---|
| Continuous 3D movement: walk, climb, jump, land, stop at region walls | `Simulation::step` → `Terrain::walk` (Rapier kinematic capsule) | `climb_jump_land_and_stop_at_walls`, `walkers_cross_flat_ground_without_sticking` | Characters pass through each other. |
| Solid buildings | `Terrain::new` adds one static Rapier cuboid per `Building` from `base` and `size_mm`; `Terrain::walk` sweeps against it | `players_stop_at_building_walls`, `residents_keep_out_of_walls_all_day_and_still_reach_home_and_work`, `generated_residents_commute_shelter_and_replay_at_60_hz` (checks every resident against every generated wall each second), `nobody_spawns_inside_a_building`, `obstacle.rs` unit tests | A building is one solid box from 1 m below its base to its roof. No doors, interiors or per-layer shapes. Roofs can be stood on if reached. **Tests only** for players in the hamlet fixture; the client inherits it untested. |
| Standing places outside the walls | `Simulation::new` → `Obstacles::clear_of`; `Simulation::doorstep`, `Simulation::bench` | Same tests | A resident rests, shelters and spawns on the doorstep 450 mm outside the home's +Z wall, works at a bench 1 m outside the workplace's +X wall and gathers 2.5 m outside the home's +Z wall. Players spawn on the nearest open ground to the settlement centre. |
| Routing around buildings | `Resident::steering` → `Obstacles::waypoint` | `a_walk_straight_at_a_house_goes_around_it`, `a_route_threads_a_row_of_houses`, the day-long tests above | Corner-to-corner detours around axis-aligned boxes, at most four per tick. Not a navmesh: scatter, water and other characters are ignored. |
| Gathering raw materials | `RegionIntent::Gather` → `Crafter::work`; `Simulation::material` | `gathering_takes_an_uninterrupted_second_and_yields_the_ground_underfoot`, `craft.rs` unit tests | **Live & Wired** in the desktop client. Hold for 60 ticks, less 6 per athletics level. The dominant biome at the nearest height sample decides: grass gives a reed, dirt clay, rock or snow ore. Nothing is depleted. Any other input restarts the task. 16 inventory slots; a full pack rejects the frame. |
| Crafting with maker history | `RegionIntent::Craft(ItemKind)` → `Inventory::craft` | `a_pot_is_gathered_crafted_and_gifted_with_its_maker_remembered`, `practice_raises_skill_levels_and_the_quality_of_later_work`, `elnath_core` `craft.rs` unit tests | **Live & Wired** in the desktop client. Two recipes: pot (clay + reed, within 1.5 m of a cottage wall, Pottery) and blade (ore + reed, at a forge, Smithing). Hold for 120 ticks. The item records `maker_id` (actor slot), `tick_crafted`, `quality` and `skill_level`. Items have no use besides gifting. |
| Gifting | `RegionIntent::Gift(NpcId, slot)` → `Routine::receive` | Same pot test; `a_gift_is_remembered_with_its_maker_and_earns_trust` | **Live & Wired** in the desktop client. Within 2 m. The resident keeps a `ReceivedGift` memory holding the item and its maker history, counts the gift and gains trust: 1 for a raw material, 1 + quality / 25 for crafted work. Trust lengthens the resident's attention like favours do. The item is consumed; residents hold no inventory. |
| Skills | `Skills` on each actor (`Simulation::skills`) and each resident (`Resident::skills`) | `practice_raises_skill_levels_and_the_quality_of_later_work`, `athletics_shortens_gathering`, the day-long tests above | **Live & Wired** in the desktop client. Foraging, Smithing, Pottery, Athletics. One point per finished gather or craft, and per 25 m walked. Levels at 2, 5, 9, 14 and 20 points, cap 5. Crafted quality is 30 + 14 per level. Foraging level has no effect yet. Residents earn points from their routine but make no items. |
| Atomic frames, greet and help within 2 m | `Simulation::step` with `RegionIntent` | `invalid_frames_are_atomic_and_help_requires_proximity` | One bad action rejects the whole frame. A frame is one 60 Hz tick and a move is at most 75 mm (`MM_PER_TICK`). |
| World clock: day counter and Dawn, Morning, Midday, Dusk, Night | `WorldClock::at(seed, tick)`, read by `Simulation::clock` | `clock_advances_with_ticks_and_matches_the_pure_function`, `clock.rs` unit tests | A day is 240 s (14,400 ticks at 60 Hz): Dawn 0–60 s, Morning 60–105, Midday 105–150, Dusk 150–190, Night 190–240. |
| Weather: Clear, Breeze, Rain, Storm | `WorldClock::at`, seeded by `region.id.seed` | Same tests; `storms_send_every_resident_indoors` searches seeds for a storm | Changes every 30 s by at most one step. Weather has no effect on terrain, water or player movement. |
| Time of day steers residents: gather at dawn, work in the morning and at midday, socialize at dusk, rest at night | `Routine::decide` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza`, `routine.rs` unit tests | Morning and Midday score identically. Needs still compete, so a resident can do something else. |
| Storm shelter | `Routine::decide`, `Simulation::whereabouts` | `storms_send_every_resident_indoors`, `a_response_that_ends_in_a_storm_earns_no_credit_and_sends_the_resident_in`, `generated_residents_commute_shelter_and_replay_at_60_hz` | A resident answering a player's greeting or help stays out until the response ends, then heads in on that same second. "Indoors" means standing on the doorstep or at the bench outside the wall; there are no interiors. |
| Resident profile from the bundle: name, traits, history, daily drive, home, workplace | `Simulation::new` keeps `elnath_core::Resident` as `Resident::profile` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza` | History and daily drive are carried and checkpointed. Nothing reads them for decisions. The secondary trait adds a smaller score than the primary. |
| Commute between home and workplace | `Resident::destination`, `Simulation::whereabouts` | Same test | Walks between the doorstep and the bench, around buildings. See routing above. |
| Plaza gatherings | `Simulation::plaza`, ring of 8 standing points | Same test; `neighbour_bonds_and_memories_survive_a_checkpoint`; `plazas_and_lots_outside_the_terrain_are_rejected` | Pairing is by resident order, not by distance. A bundle whose plaza centre or lot base is outside the terrain is refused. |
| Bonds between residents | `Routine::chat` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Friends after 10 s together. 16 bonds per resident; when full, the weakest is replaced. |
| Relationships with players | `Greet`, `Help` → `Routine::meet` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `expedition_replays_potter_favours_once_per_delivery` | Keyed by actor slot. Slots must map to the same players after restore. |
| Episodic memories with day, time and weather | `Routine::episodes` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Events: met a player, helped by a player, received a gift, befriended, sheltered from a storm, gathered at the plaza. Newest 32 kept. |
| Checkpoint save and restore | `Simulation::save`, `Simulation::restore` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `neighbour_bonds_and_memories_survive_a_checkpoint`, `restore_rejects_forged_clock_schema_lots_and_bonds`, `checkpoints_from_older_schemas_are_rejected`, `restore_rejects_unsupported_grounded_bodies_and_needs_above_the_cap`, `restore_rejects_forged_inventories_skills_tasks_and_bodies_in_walls`, `a_checkpoint_mid_task_restores_inventory_skills_and_progress`; `generated_residents_commute_shelter_and_replay_at_60_hz` restores a checkpoint every 10 s | Schema 4 adds inventories, skills, the task in progress and gift memories. Schema 3 and older checkpoints are rejected, with no migration. Restore also rejects needs above 12, a body that claims support more than 150 mm from the surface or with vertical speed, a body inside a building, an item whose maker or craft tick cannot exist, and task progress without a task. The digest detects corruption, not forgery. |
| Personality, trade and purpose change choices | `Routine::decide` | `preferences_trade_and_purpose_each_change_the_choice`, `autonomous_resident_moves_and_completes_a_variety_of_goals` | |
| Generated region driven for one day | `generate` → `Simulation::new` → 14,400 × `Simulation::step` | `generated_residents_commute_shelter_and_replay_at_60_hz` (seed 8, nine lots) | One seed. Residents only, no player actors. |
| CPU benchmark | `examples/bench_sim.rs` | Compiled by clippy `--all-targets`. Not executed in this run. | |

## World features (`elnath_worldgen`, `elnath_client`)

| Feature | Entry | Evidence | Status |
|---|---|---|---|
| Region bundle as JSON on stdout: `elnath_worldgen SEED [X Z]` | `main` → `generate` | `cli_matches_library_and_tampering_changes_digest` spawns the binary | **Live & Wired** |
| Terrain heights and biome weights that match across region borders | `elevation`, `generate` | `independent_regions_share_heights_and_biomes_on_both_axes`, `replay_after_neighbour_generation_keeps_the_same_digest` | **Live & Wired** |
| Water and scatter zones on the final terrain | `generate` | `water_and_scatter_follow_the_final_terrain` | **Live & Wired** |
| Graded settlement: lots, roads, plaza, building volumes | `settlement::grade`, `settlement::place` | `lots_are_grounded_populated_and_forbidden_neighbours_are_absent`, unit `rejects_flooded_and_steep_sites_before_grading` | **Live & Wired** |
| One resident per lot with name, two traits, history, daily drive, home and workplace | `seed_resident` | `lots_are_grounded_populated_and_forbidden_neighbours_are_absent` | **Live & Wired** |
| Bundle digest and verification | `WorldBundle::new`, `WorldBundle::verify` | `cli_matches_library_and_tampering_changes_digest`; `Simulation::new` and `Simulation::restore` call `verify` | Tests only. No shipped binary verifies a bundle it reads. |
| Desktop client walks seed 42 region 0,0 with WASD, jumps with Space, orbits with left/right and zooms with up/down | `sample`, `advance`, `interpolate`, `follow` | `fixed_ticks_buffer_jump_interpolate_every_root_and_replay`, `same_walk_at_60_and_144_frames_per_second` | Movement tested. Interactive orbit and zoom untested. |
| Hold F to gather, hold C at a cottage or forge to craft, press G to gift the newest craft within 2 m | `sample` → `Controls::intent` → `RegionJournal::submit` → `Simulation::step` | `village_keys_gather_craft_gift_newest_and_replay`, `work_cancels_on_release_and_rejections_keep_time_and_replay` | **Live & Wired**. One product per hold. Rejected actions consume an idle tick. |
| Material and product counts, newest quality per type, four skill levels, progress, stamp and gift toasts | `hud::spawn`, `hud::refresh`, `Feedback` | Same two client tests and hidden Vulkan capture of two gathers | **Live & Wired**. No slot browser or manual gift selection. |
| Nearby-resident card with name, job, traits, motivation, daily drive and last memory | `hud::refresh` | `plaza_visitor_is_greeted_then_helped_once_per_press`, hidden plaza capture | **Live & Wired** |
| Region badge, position, controls and time/weather | `hud::spawn`, `hud::refresh`, `clock_label` | `clock_uses_region_weather_and_wraps_at_midnight`, hidden plaza capture | **Live & Wired**. Display follows the simulation clock from dawn. |
| Residents follow routines, greet and accept help | `advance`, `interpolate`, `interaction`, `hud::refresh` | `plaza_visitor_is_greeted_then_helped_once_per_press` | **Live & Wired**. E greets, then helps. |
| Painted village, meadow, bough-shaded foliage, water and sky | `paint::register`, `scenery::spawn`, `garden::plant` | `shared_meshes_have_finite_unit_normals_and_complete_colors`, `water_uses_wet_elevation_and_skips_dry_cells`, hidden plaza capture | **Live & Wired**. Coast unreviewed. |
| HDR bloom, wind grass and player contact | `setup`, `GrassAssets::plant`, `GrassInteractor` | `meadow_and_hdr_follow_the_playable_scene`, `grass_avoids_paving_houses_and_wet_corners`, Vulkan blade readback | **Live & Wired** for HDR and grass. Trampling is wired, footprint behavior unreviewed. |
| Courier and residents with directional face shadows, hair sheen, eye reflections and distance-scaled outlines | `DressingRoom::dress`, `silk::dress`, `silk.wesl` | `cheek_maps_favor_opposite_lights_and_split_under_the_fringe`, hidden Vulkan capture checks animation, gaze, maps, colored hulls and pipeline errors | **Live & Wired** for the bundled rig. The earlier MToon override run predates this pass. No human playtest. |
| Solo resident replies, blinks and facial reactions | `advance` ? `expression::animate` ? VRM expression pass ? `silk::paint_expression` | `plaza_visitor_is_greeted_then_helped_once_per_press`, `village_keys_gather_craft_gift_newest_and_replay`, `staggered_blinks_close_hold_and_reopen`, speaking portrait capture | **Live & Wired** for the bundled rig. Online greeting via `receive` is wired, untested. |
| Local traveler's five vowel shapes from raw PCM | `--voice-pcm`, `voice::register`, `Voice::at`, `viseme::spectrum`, `expression::animate` | `voice_playhead_samples_the_playing_frame`, `spectral_vowels_and_invalid_frames`, `dialogue_transitions_and_release` | **Live & Wired** with synthetic PCM through a muted Bevy audio sink. Audible playback and real speech timing untested. |
| Hidden smoke capture: `elnath_client --smoke DIR` | `smoke::Smoke` | Unit test `blank_frame_with_hud_fails`, verified Vulkan PNG readback | **Live & Wired** |

## Multi-region world (`elnath_sim::Atlas`)

Stage 9A. Regions of one seed joined into one world, in the simulation library only. No shipped binary builds an `Atlas`: the terminal, the desktop client and `elnath_net` each still run one `Simulation`, so every row is Tests only. All five tests are in `crates/elnath_sim/tests/atlas.rs` and use `elnath_worldgen::generate` on seed 8.

| Feature | Entry | Evidence | Status |
|---|---|---|---|
| Regions generated on demand from one seed | `Atlas::new(seed, actors, source)` generates region `[0, 0]`. `Atlas::step` asks `source` for a neighbour the first time an actor walks into its border. | `an_actor_walks_over_the_border_onto_the_shared_seam`: the world holds `[0, 0]` only until the crossing, then `[0, 0]` and `[1, 0]` | Tests only. Generation runs inside the crossing tick. Its cost is unmeasured. |
| Walking over a region border | `Atlas::step`, `Atlas::cross`: an actor within 400 mm (`BORDER_REACH_MM`) of an edge who moves outward is placed 400 mm inside the neighbour at the same position along the border, standing on its surface, with inventory, skills and task. `Atlas::world_position` gives one coordinate across regions. | Same test: both bundles hold equal heights on all 65 samples of the shared edge; the actor leaves `[0, 0]` and arrives in `[1, 0]` at local X 400 mm, at most 875 mm further east in world space and within 75 mm on Z, with the gathered item and skills; the slot left behind is empty; one step back west returns to `[0, 0]` | Tests only. The crossing is a hop of about 0.8 m, because a capsule stops 310 mm from the edge wall. A jump ends at the border: the actor arrives grounded. |
| Refused crossing | A neighbour that fails to generate, returns another region, differs in size or has no room at the arrival point leaves the actor in place. `Atlas::step` returns one `Crossing` with the reason. A failed region is not generated again. | `a_region_that_cannot_be_generated_turns_the_actor_back`: `Region generation failed`, the actor stays in `[0, 0]`, the world keeps stepping, and a frame with an oversized move is rejected whole with the digest unchanged | Tests only |
| Empty regions do not tick | `Atlas::step` steps only regions an actor stands in. `Atlas::status` reports `Dormant { since }`. | `an_actor_walks_over_the_border_onto_the_shared_seam` and `an_empty_region_sleeps_and_catches_up_when_someone_returns`: the region left behind stays at the tick the actor left while the occupied one advances 60 ticks per second. `two_actors_keep_two_regions_running_and_restore_alike`: with one actor in each of `[0, 0]` and `[1, 0]` both regions tick, and a restored copy reaches the same world and per-region digests after 2 s of further movement | Tests only |
| Fast-forward on return | `Simulation::fast_forward(to)`, called from `Atlas::cross` on arrival: clock, weather and settlement events advance as in `step`, residents decide once per missed second through the same `decide` and `converse` functions `step` uses, with no physics. | `an_empty_region_sleeps_and_catches_up_when_someone_returns`: after 300 s away (more than one 240 s day) the region wakes at the world tick with the world clock, a later day, every resident with completed errands, and the same digest on a second run | Tests only. Coarse: each resident is treated as having arrived every second, so walking time and athletics practice are skipped, and a resident stands at its destination afterwards only if the time away covers the straight-line walk. A fast-forwarded region does not match one that ticked at 60 Hz. |
| Dormant regions held as deltas | `Atlas::unload_dormant`, and automatically beyond 8 empty regions (`DORMANT_LOADED_MAX`): terrain and physics are dropped and `Simulation::delta` is kept. `Simulation::rebuild` regenerates the region from the seed on return. | Same test: a world whose empty region was reduced to its delta reaches the same digest as one that kept it in memory | Tests only |
| Delta-only save | `Atlas::save`, `Atlas::restore(source, bytes)`, `Atlas::digest`: seed, tick, each actor's region, body, inventory, skills and task, and for each simulated region its bundle digest, last tick, residents' routines (memories, bonds, standing, hearsay), skills and bodies, and settlement events. | `a_save_holds_deltas_without_terrain_and_restores_the_same_world`: the save of two visited regions is 6,180 bytes against 233,577 bytes for the two bundles and contains no heights, water, biome weights, scatter or settlement; the restored world has the same digest and the same save bytes, and both worlds reach the same digest after the dormant region wakes; a changed digest, terrain that differs from the saved bundle digest and another seed's regions are refused | Tests only. No file I/O: the caller stores the bytes. A dormant region's delta is checked against its terrain only when an actor next enters it. |

## Multiplayer zone (`elnath_net`)

Run `elnath_server` and `elnath_client --connect 127.0.0.1:5000` for one local Lightyear 0.31.0 zone. Solo stays the desktop default. The terminal still runs the flooded road.

| Feature | Entry | Evidence | Status |
|---|---|---|---|
| Shared 3D village | `online::join` reads the server region ID. `sync_avatars` follows the assigned slot, dresses nearby players and residents, and removes departed bodies. | `network_scene_tracks_the_assigned_slot_and_removes_departed_peers` and connected hidden GPU smoke | **Live & Wired** on loopback. Remote players wear the public VRM. |
| Headless 60 Hz zone server | `elnath_server` generates region (0, 0). `server(sim, key, listen)` builds a Bevy app with no window or renderer. `ZoneServer::step` is the only caller of `Simulation::step` in the crate and runs once per fixed tick. | `two_clients_converge_on_the_authoritative_zone_through_a_reconnect` (`crates/elnath_net/tests/convergence.rs`) | **Live & Wired** |
| Two clients, seated by connect-token id | `links` seats each connected peer in the first free actor slot, keyed by its netcode client id | Same test: ids 1 and 2 get slots 0 and 1 | **Live & Wired**. The desktop times out after 10 seconds without a seat. |
| Intents: move, jump, gather, craft, gift | `submit(client, intent, ticks)` sends `Submit`. The server applies the intent on each of the next `ticks` ticks (at most 600). A later submission replaces an earlier one. | Same test: one client jumps and walks while the other walks, gathers clay and reeds, fires a pot and gives it to the potter. The resident's gift count on the server is 1. | The desktop sends all seven actions through `online::send`. Hidden smoke exercises Gather. The client displays server poses without prediction or network interpolation. |
| Refused intents | `Simulation::check` validates one slot. A refused slot idles for that tick, loses its hold and gets `OwnerState.rejected` with the sequence number, tick and reason. Other slots are unaffected. | Same test: a gift from out of range is reported to its sender as `Outside interaction range`, moves nothing and leaves the other client's state clean | The desktop displays the server reason. Refusal tested in the library. |
| Replicated poses with area-of-interest cells | Each resident and each seated actor is one replicated entity (`Who`, `Pose`) filed in the room of its 8 m cell. A client is subscribed to the 3×3 cells around its own body. | Same test: two cells apart, neither client holds the other's body, the far client holds no residents, and each client's poses equal `ZoneServer::visible_to` | **Live & Wired**. Filtering is on X and Z only. |
| Owner-only inventory and task | `OwnerState` (slot, inventory, task progress, last sequence, rejection) goes to the owning link on a reliable ordered channel when it changes | Same test: inventory `[Clay, Reed]`, then `[Pot]` with maker 0, then empty after the gift | **Live & Wired**. Desktop shows pack, levels, material and task progress. |
| Authoritative tick and digest | One `ZoneStamp { tick, digest }` entity is sent to every client each tick. The digest is `Simulation::digest` (BLAKE3). | Same test: with the simulation paused, both clients hold the server's tick and digest. `replay` of `ZoneServer::frames` reproduces that digest. Two clients in one cell hold equal poses and equal `ZoneView::digest`. | The desktop uses the tick for lighting and the HUD. Digest verification is test-only. The digest is recomputed every tick from the whole state. Cost at scale is unmeasured. |
| Disconnect and reconnect | A seat stays reserved for its client id. A dropped link removes the body and clears the held intent. Rejoining with the same id returns the same slot. | Same test: the potter leaves with a pot in the pack, the zone keeps ticking for the other client, and the potter rejoins to slot 0 with the same pot at the same position. No duplicate bodies remain on either client. | Same-ID reconnect is tested in the library. Each desktop launch claims a fresh ID. Seats are never freed. Nothing survives a server restart. |
| UDP transport | `server(sim, key, Some(addr))` listens on UDP. `join_udp` connects to the address in the token. | `a_client_joins_moves_and_converges_over_loopback_udp` (`crates/elnath_net/tests/udp.rs`): one client over 127.0.0.1 walks 1.5 m and matches the server's digest and the journal replay | **Live & Wired** on loopback. No test over a real network, with loss or with delay. |
| In-process transport | `join_local` links a client app to a server app over a channel pair. The netcode handshake and encryption still run. | The convergence test uses it for both clients | Tests only |

## Gaps

| Gap | Detail |
|---|---|
| Region persistence | The desktop journal records accepted intent changes in memory only. The terminal uses the separate flooded-road save file. `Atlas::save` returns bytes and nothing writes them to disk. |
| The multi-region world is not playable | No binary builds an `Atlas`. The client renders one region and `elnath_net` serves one `Simulation`. Neighbouring terrain is not drawn, so a player could not see across a border. Every loaded region keeps a body for every actor slot: an actor who is elsewhere is parked at that region's spawn point and idles there. Regions never unload from a save, and one actor count is fixed for the whole world at `Atlas::new`. |
| Weather is cosmetic outside resident choices | No rain on terrain, no effect on the tide or on player movement. |
| No interiors or general pathfinding | Buildings are solid boxes. Residents route around them corner to corner and stand outside the walls. Characters do not collide with each other. |
| Raw materials are not guaranteed near a settlement | Seed 8 has reeds, clay and ore within 40 m of its centre (`generated_residents_commute_shelter_and_replay_at_60_hz`). The client route test gathers all three in seed 42. Other seeds are unknown. |
| Local multiplayer only | The binaries restrict connections to IPv4 loopback. Online resident relationship details and local event badges are omitted. No prediction, interpolation, accounts, persistence or server restart recovery. Connect tokens are built by the client from the server's own key, which is for local development only. |
| No database | Saves are local files. PostgreSQL from `SPEC.md` is not wired. |
| No audio, no combat | No code. |
| NPC lines are fixed text | Potter and apprentice lines are string literals. Resident history and daily drive are data only. |
| `cancel`, `apprentice`, terminal `move` | Reachable from the terminal, typed by no test. |
| Client outside CI | `.github/workflows/ci.yml` does not build or test `elnath_client`. |
| Platforms | Only Windows was run locally. |

## Updating this file

Change a row when its caller or its test changes. Run `python -I -B tools/generate_architecture_map.py` and take callers from the new map. Set **Live & Wired** only after the test named in the row passes on the commit being described.
