# Elnath feature catalog

Scope: what a player or the world generator can do in this workspace today, who calls it, and what proves it.
Code is named by function and tests by test name. `docs/ARCHITECTURE_MAP.md` holds the generated `file:line` for each.

Stage names used here: **Stage 2** is generated regions (terrain, water, settlement, residents), the continuous 3D region simulation and the walkable desktop client. **Stage 3B** is the living simulation: world clock, weather, resident commutes, plaza gatherings, bonds and memories. **Stage 6A** is solid buildings, gathering, crafting with maker history, gifting and skills in the region simulation. **Stage 7A** is directed trust, reputation and boundaries, plaza gossip with attribution, and the storm shortage and dusk gathering events.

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
| `cargo test --locked -p elnath_core -p elnath_sim -p elnath_worldgen` | exit 0, 52 passed, 0 failed |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 |
| `python -I -B tools/test_architecture_map.py` | exit 0 |

`elnath_client` was not built or tested in this run. Its last Windows checks were for the preview art pass: `cargo test -p elnath_client` and a hidden 1280×720 Vulkan capture of the plaza. No human playtest. Nothing was run on Linux or macOS. The pinned minimum toolchain 1.97.1 was not tested.

Test files: `crates/elnath_sim/tests/expedition.rs` (16 tests), `crates/elnath_sim/tests/region_sim.rs` (12 tests), `crates/elnath_sim/tests/worldgen_sim.rs` (1 test), `crates/elnath_worldgen/tests/regions.rs` (5 tests). Unit tests: `elnath_core` 1, `elnath_sim` 16 (`clock.rs` 2, `routine.rs` 7, `simulation.rs` 6, `lib.rs` 1), `elnath_worldgen` 1. The 52 counts these. `elnath_client` has 7 unit tests, not run here.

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

Callers: `crates/elnath_sim/tests/region_sim.rs`, `crates/elnath_sim/tests/crafting.rs`, `crates/elnath_sim/tests/living.rs`, `crates/elnath_sim/tests/worldgen_sim.rs`, unit tests in `simulation.rs`, `obstacle.rs` and `craft.rs`, `crates/elnath_sim/examples/bench_sim.rs`, and `elnath_client` (`setup` constructs a `Simulation`, `advance` steps it with `Move`, `Greet` and `Help`). One `Simulation::step` is one 60 Hz tick. `elnath` runs the flooded road only. The Stage 6A intents `Gather`, `Craft` and `Gift` are sent by tests only: no front end has a key, inventory view or skill view for them. Building collision applies to every caller, the client included, but the client was not changed or playtested in Stage 6A. Stage 7A runs inside `Simulation::step`, so the client's residents gossip, hold shortages and gather at dusk, and a resident greeted three times while already attending stops answering for a day. The client shows none of it and was not changed, built against a display or playtested in Stage 7A.

| Feature | Entry | Evidence | Limits |
|---|---|---|---|
| Continuous 3D movement: walk, climb, jump, land, stop at region walls | `Simulation::step` → `Terrain::walk` (Rapier kinematic capsule) | `climb_jump_land_and_stop_at_walls`, `walkers_cross_flat_ground_without_sticking` | Characters pass through each other. |
| Solid buildings | `Terrain::new` adds one static Rapier cuboid per `Building` from `base` and `size_mm`; `Terrain::walk` sweeps against it | `players_stop_at_building_walls`, `residents_keep_out_of_walls_all_day_and_still_reach_home_and_work`, `generated_residents_commute_shelter_and_replay_at_60_hz` (checks every resident against every generated wall each second), `nobody_spawns_inside_a_building`, `obstacle.rs` unit tests | A building is one solid box from 1 m below its base to its roof. No doors, interiors or per-layer shapes. Roofs can be stood on if reached. **Tests only** for players in the hamlet fixture; the client inherits it untested. |
| Standing places outside the walls | `Simulation::new` → `Obstacles::clear_of`; `Simulation::doorstep`, `Simulation::bench` | Same tests | A resident rests, shelters and spawns on the doorstep 450 mm outside the home's +Z wall, works at a bench 1 m outside the workplace's +X wall and gathers 2.5 m outside the home's +Z wall. Players spawn on the nearest open ground to the settlement centre. |
| Routing around buildings | `Resident::steering` → `Obstacles::waypoint` | `a_walk_straight_at_a_house_goes_around_it`, `a_route_threads_a_row_of_houses`, the day-long tests above | Corner-to-corner detours around axis-aligned boxes, at most four per tick. Not a navmesh: scatter, water and other characters are ignored. |
| Gathering raw materials | `RegionIntent::Gather` → `Crafter::work`; `Simulation::material` | `gathering_takes_an_uninterrupted_second_and_yields_the_ground_underfoot`, `craft.rs` unit tests | **Tests only.** Hold for 60 ticks, less 6 per athletics level. The dominant biome at the nearest height sample decides: grass gives a reed, dirt clay, rock or snow ore. Nothing is depleted. Any other input restarts the task. 16 inventory slots; a full pack rejects the frame. |
| Crafting with maker history | `RegionIntent::Craft(ItemKind)` → `Inventory::craft` | `a_pot_is_gathered_crafted_and_gifted_with_its_maker_remembered`, `practice_raises_skill_levels_and_the_quality_of_later_work`, `elnath_core` `craft.rs` unit tests | **Tests only.** Two recipes: pot (clay + reed, within 1.5 m of a cottage wall, Pottery) and blade (ore + reed, at a forge, Smithing). Hold for 120 ticks. The item records `maker_id` (actor slot), `tick_crafted`, `quality` and `skill_level`. Items have no use besides gifting. |
| Gifting | `RegionIntent::Gift(NpcId, slot)` → `Routine::receive` | Same pot test; `a_gift_is_remembered_with_its_maker_and_earns_trust` | **Tests only.** Within 2 m. The resident keeps a `ReceivedGift` memory holding the item and its maker history, counts the gift and gains trust: 1 for a raw material, 1 + quality / 25 for crafted work. Trust lengthens the resident's attention like favours do. The item is consumed; residents hold no inventory. |
| Skills | `Skills` on each actor (`Simulation::skills`) and each resident (`Resident::skills`) | `practice_raises_skill_levels_and_the_quality_of_later_work`, `athletics_shortens_gathering`, the day-long tests above | **Tests only.** Foraging, Smithing, Pottery, Athletics. One point per finished gather or craft, and per 25 m walked. Levels at 2, 5, 9, 14 and 20 points, cap 5. Crafted quality is 30 + 14 per level. Foraging level has no effect yet. Residents earn points from their routine but make no items. |
| Atomic frames, greet and help within 2 m | `Simulation::step` with `RegionIntent` | `invalid_frames_are_atomic_and_help_requires_proximity` | One bad action rejects the whole frame. A frame is one 60 Hz tick and a move is at most 75 mm (`MM_PER_TICK`). |
| World clock: day counter and Dawn, Morning, Midday, Dusk, Night | `WorldClock::at(seed, tick)`, read by `Simulation::clock` | `clock_advances_with_ticks_and_matches_the_pure_function`, `clock.rs` unit tests | A day is 240 s (14,400 ticks at 60 Hz): Dawn 0–60 s, Morning 60–105, Midday 105–150, Dusk 150–190, Night 190–240. |
| Weather: Clear, Breeze, Rain, Storm | `WorldClock::at`, seeded by `region.id.seed` | Same tests; `storms_send_every_resident_indoors` searches seeds for a storm | Changes every 30 s by at most one step. Weather has no effect on terrain, water or player movement. |
| Time of day steers residents: gather at dawn, work in the morning and at midday, socialize at dusk, rest at night | `Routine::decide` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza`, `routine.rs` unit tests | Morning and Midday score identically. Needs still compete, so a resident can do something else. |
| Storm shelter | `Routine::decide`, `Simulation::whereabouts` | `storms_send_every_resident_indoors`, `a_response_that_ends_in_a_storm_earns_no_credit_and_sends_the_resident_in`, `generated_residents_commute_shelter_and_replay_at_60_hz` | A resident answering a player's greeting or help stays out until the response ends, then heads in on that same second. "Indoors" means standing on the doorstep or at the bench outside the wall; there are no interiors. |
| Resident profile from the bundle: name, traits, history, daily drive, home, workplace | `Simulation::new` keeps `elnath_core::Resident` as `Resident::profile` | `residents_carry_their_profile_and_commute_between_home_work_and_plaza` | History and daily drive are carried and checkpointed. Nothing reads them for decisions. The secondary trait adds a smaller score than the primary. |
| Commute between home and workplace | `Resident::destination`, `Simulation::whereabouts` | Same test | Walks between the doorstep and the bench, around buildings. See routing above. |
| Plaza gatherings | `Simulation::plaza`, ring of 8 standing points | Same test; `neighbour_bonds_and_memories_survive_a_checkpoint`; `plazas_and_lots_outside_the_terrain_are_rejected` | Pairing is by resident order, not by distance. A bundle whose plaza centre or lot base is outside the terrain is refused. |
| Bonds between residents | `Routine::chat` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Friends after 10 s together. 16 bonds per resident; when full, the weakest is replaced. |
| Directed trust, reputation and boundaries | `Bond` (resident → resident) and `Relationship` (resident → player): `trust`, `reputation`, `Boundaries { confides, space_until }`. Written by `Routine::chat`, `Routine::hear`, `Routine::meet`, `Routine::receive`, `Routine::regard` | `directed_standing_hearsay_and_events_survive_a_checkpoint`, `standing_is_bounded_and_checked_on_restore`, `a_pestered_resident_asks_for_a_day_of_space`, `neighbour_bonds_and_memories_survive_a_checkpoint` | **Tests only** for anything a player can see: no front end shows trust, reputation or boundaries. Each side keeps its own numbers, so A's trust in B can differ from B's in A. Neighbour trust: 1 per 5 s together at the plaza and 1 per piece of news heard from them, cap 100. Reputation runs -20 to 20 and is about players, plus 1 for a neighbour heard to have gathered during a shortage. `confides` turns on at trust 2 and is never withdrawn from a neighbour. `space_until` is set for players only: three greetings while the resident is already attending earn a refusal until the next day, reputation -2 and an `AskedForSpace` memory; a favour or gift clears it. Residents never refuse each other. |
| Plaza gossip with attribution | `Simulation::step` → `Routine::tell`, `Routine::hear`; read with `Routine::heard`, `Routine::confidences` | `a_fine_gift_is_known_only_to_those_told_of_it_at_the_plaza` (audits every second of two days: each new hearer stood at the plaza beside a teller who already knew), `news_reaches_only_those_told_and_names_its_teller`, `only_noteworthy_memories_are_told`, `hearsay_is_bounded_and_forgets_the_oldest`, `restore_rejects_forged_events_and_hearsay` | **Tests only**: no front end shows hearsay, and no dialogue reads `confidences`. A resident tells a plaza partner they confide in one piece of news per second: an own memory or hearsay at most 2 days old. Told: a crafted gift of quality 44 or more (pottery or smithing level 1), a player's help, a player's shortage gift, asking a player for space, sheltering from a storm, gathering during a shortage. The listener stores `HeardFrom { teller, witness, hops, heard, episode }`, first teller only, 16 kept, 3 hops at most. Hearsay changes a player's reputation with the hearer, at once if they have met and at the first meeting otherwise. Partners are the two neighbours in resident order, so who hears first depends on slot order, not distance. News of the flooded-road potter goes nowhere: he has no neighbours. |
| Settlement events: supply shortage, dusk gathering | `LocalEvents::advance` once per second in `Simulation::step`; read with `Simulation::local_event`, `Simulation::shortage`; scored in `Routine::decide_amid` | `a_storm_leaves_a_shortage_that_residents_and_gifts_relieve`, `a_shortage_sends_the_same_resident_gathering_more` (same checkpoint with and without the event), `settlement_events_shift_the_same_resident_to_another_goal`, `gifts_that_answer_an_event_earn_more`, `a_long_storm_leaves_a_shortage_that_supplies_or_time_end`, `a_trusting_settlement_gathers_on_a_fair_dusk_only` | **Tests only** for the player's part: `Gift` has no front-end key, and no front end names the event. Nothing is scheduled. A storm of 10 s or more leaves a shortage of 2 supplies per resident when it passes. It adds 24 to every resident's Gather score, by day and by night. A resident's finished gather meets 1 and leaves a `RelievedShortage` memory; a player's gift meets 2, earns 2 extra trust and reputation 2, and a raw gift also fills the resident's stores. Unmet after 240 s, it lapses with no consequence. A dusk gathering starts at dusk in clear or breezy weather when mean firsthand trust per resident is 4 or more and there is no shortage; it adds 10 to Socialize and 1 trust to a crafted gift. The valley potter sees no events. |
| Relationships with players | `Greet`, `Help` → `Routine::meet` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `expedition_replays_potter_favours_once_per_delivery` | Keyed by actor slot. Slots must map to the same players after restore. |
| Episodic memories with day, time and weather | `Routine::episodes` | `neighbour_bonds_and_memories_survive_a_checkpoint` | Events: met a player, helped by a player, received a gift, befriended, sheltered from a storm, gathered at the plaza, gathered during a shortage, given supplies by a player during a shortage, asked a player for space. Newest 32 kept. |
| Checkpoint save and restore | `Simulation::save`, `Simulation::restore` | `checkpoint_preserves_motion_goals_and_distinct_relationships`, `neighbour_bonds_and_memories_survive_a_checkpoint`, `restore_rejects_forged_clock_schema_lots_and_bonds`, `checkpoints_from_older_schemas_are_rejected`, `restore_rejects_unsupported_grounded_bodies_and_needs_above_the_cap`, `restore_rejects_forged_inventories_skills_tasks_and_bodies_in_walls`, `a_checkpoint_mid_task_restores_inventory_skills_and_progress`, `directed_standing_hearsay_and_events_survive_a_checkpoint`, `restore_rejects_forged_events_and_hearsay`; `generated_residents_commute_shelter_and_replay_at_60_hz` restores a checkpoint every 10 s | Schema 5 adds directed trust, reputation and boundaries, hearsay and settlement events. Schema 4 and older checkpoints are rejected, with no migration: a schema 4 region session cannot be resumed. The terminal journal is unaffected, because the potter's routine is not saved. Restore also rejects trust or reputation past its cap, a confidence without the trust for it, a request for space more than a day ahead, hearsay that names a missing resident, the hearer as its own teller or witness, or an event not worth telling, and event state that disagrees with the clock. Restore also rejects needs above 12, a body that claims support more than 150 mm from the surface or with vertical speed, a body inside a building, an item whose maker or craft tick cannot exist, and task progress without a task. The digest detects corruption, not forgery. |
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
| Desktop client: walk seed 42 region 0,0 with WASD, orbit Q/E, zoom Up/Down, chase camera | `elnath_client` `main` → `setup`, `walk`, `follow` | Unit tests `preview_spawns_on_clear_ground_with_a_nearby_resident`, `movement_is_normalized_and_opposites_cancel` | Wired. Movement math and spawn tested, interactive orbit and zoom untested. |
| Nearby-resident card with name, job, traits, motivation, daily drive and last memory | `hud::refresh` | `preview_spawns_on_clear_ground_with_a_nearby_resident`, hidden plaza capture | **Live & Wired** |
| Region badge, position, controls and time/weather | `hud::spawn`, `hud::refresh`, `clock_label` | `clock_uses_region_weather_and_wraps_at_midnight`, hidden plaza capture | **Live & Wired**. Display starts at noon and follows preview time. |
| Residents pace near home and face a player within 5 m | `visit` | None found | Wired, untested. This is client-side animation, not the simulation. |
| Painted village, meadow, alpha-cut foliage, water and sky | `paint::register`, `scenery::spawn`, `garden::plant` | `shared_meshes_have_finite_unit_normals_and_complete_colors`, `water_uses_wet_elevation_and_skips_dry_cells`, hidden plaza capture | **Live & Wired**. Coast unreviewed. |
| Textured traveler and residents with face mask, hair highlights, outline and idle animation | `Wardrobe::dress`, `resident_colors` | Hidden Vulkan capture checks gaze, animation and MToon bindings | **Live & Wired**. Custom models and fallback visuals unreviewed. |
| Hidden smoke capture: `elnath_client --smoke DIR` | `smoke::Smoke` | Unit test `blank_frame_with_hud_fails`, verified Vulkan PNG readback | **Live & Wired** |

## Gaps

| Gap | Detail |
|---|---|
| The living simulation has no player-facing caller | `Simulation` runs only in tests and the benchmark. `elnath_client` animates residents itself and uses the shared clock but shows no commute or bond. `elnath` shows the clock and the potter only. |
| Generated regions are not playable | `elnath` uses the fixed `content/valley.json`. `elnath_sim` depends on `elnath_worldgen` only as a dev-dependency. `worldgen_sim.rs` feeds one generated bundle into `Simulation`; the other tests pass hand-built bundles. No shipped binary does either. |
| Region simulation has no journal | `Simulation` takes per-tick inputs and saves checkpoints. It is not behind `Journal`, so there is no intent replay for it yet. |
| Weather is cosmetic outside resident choices | No rain on terrain, no effect on the tide or on player movement. |
| No interiors or general pathfinding | Buildings are solid boxes. Residents route around them corner to corner and stand outside the walls. Characters do not collide with each other. |
| Gathering, crafting, gifting and skills have no player-facing caller | `Gather`, `Craft` and `Gift` are exercised by `crates/elnath_sim/tests/crafting.rs` only. `elnath_client` has no input, inventory or skill display for them, and its in-memory journal was not checked against them. |
| Standing, hearsay and settlement events have no player-facing view | Stage 7A runs in the client's simulation but `elnath_client` shows no trust, reputation, boundary, hearsay or event, and has no `Gift` key, so a player cannot answer a shortage. `tests/living.rs` uses a hand-built four-resident hamlet; no generated region was checked for gossip or events. |
| Events have no lasting consequence | A lapsed shortage costs nothing, and a gathering changes only scores and gift trust. Residents do not ask players for anything. |
| Raw materials are not guaranteed near a settlement | Seed 8 has reeds, clay and ore within 40 m of its centre (`generated_residents_commute_shelter_and_replay_at_60_hz`). Other seeds are unknown. |
| No networking | One process. `lightyear` and `bevy_replicon` from `SPEC.md` are not dependencies. |
| No database | Saves are local files. PostgreSQL from `SPEC.md` is not wired. |
| No audio, no combat | No code. |
| NPC lines are fixed text | Potter and apprentice lines are string literals. Resident history and daily drive are data only. |
| `cancel`, `apprentice`, terminal `move` | Reachable from the terminal, typed by no test. |
| Client outside CI | `.github/workflows/ci.yml` does not build or test `elnath_client`. |
| Platforms | Only Windows was run locally. |

## Updating this file

Change a row when its caller or its test changes. Run `python -I -B tools/generate_architecture_map.py` and take callers from the new map. Set **Live & Wired** only after the test named in the row passes on the commit being described.
