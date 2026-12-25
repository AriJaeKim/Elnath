# Wave Q1-C: Sim Dormancy, Social & Consent Bugs

- Date: 2026-12-25 JST
- Tested commit: `c38d0f6475ad1fced3756474b6b81d81f99c5897` (blind-review remediation on top of `aafc354297acd767933d3745db3d1cf66ec7cc02`)
- Base: `origin/main` at `c6ac2ba34b282cd62fd3beaa3475e10229bb1970`
- Host: Windows x86_64, debug (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Summary of Changes

1. **Active vs. `fast_forward` `npc_memories` gossip parity (`crates/elnath_sim/src/simulation/step.rs`, `crates/elnath_sim/src/simulation.rs`):** Replaced raw schedule-destination `dormant_position` with movement-derived, waypoint-following horizontal advancement (`walk_budget_mm`, `advance_dormant_xz`) and true terrain heightfield grounding (`ground_dormant_position` via `Terrain::spawn`) using reusable `Crowd::gossip_positions` scratch space. Active stepping and `fast_forward` now agree across settled residents, moving residents, uneven terrain elevation, and partial intervals (e.g., tick `299 -> 300`). Added `active_stepping_and_fast_forward_produce_identical_npc_memories`, `fast_forward_gossip_respects_partial_interval_from_tick_299_to_300`, `fast_forward_gossip_tracks_moving_residents_across_gossip_boundaries`, and `fast_forward_gossip_respects_uneven_terrain_elevation`.
2. **Prevent `shared_news().last()` from permanently shadowing `Dialogue::Offer`, including at `favours == u32::MAX` (`crates/elnath_sim/src/dialogue.rs`, `crates/elnath_sim/src/routine.rs`, `crates/elnath_sim/src/simulation/state.rs`):** Added `is_fresh_wordable_news` (enforcing `GOSSIP_DAYS` freshness and wordability) and independent per-relationship delivery tracking (`last_shared_news: Option<(u64, bool)>`, omitted from JSON when `None`) that does not rely on incrementing `favours`, so fresh gossip is delivered once on `Help` and never repeats even when `favours` saturates at `u32::MAX`. Added `unrelated_later_shared_news_never_permanently_shadows_active_offer` and `shared_news_stops_repeating_when_favours_saturate_at_u32_max`.
3. **Close `routine.rs` raw-reed / gift `space_until` reset loophole (`crates/elnath_sim/src/routine.rs`):** Updated `Routine::receive` (and `Routine::fill` confide guard) so gifting a raw reed or any item while `person.boundaries.space_until > clock.day` never shortens or clears `space_until`, keeps `confides == false`, and does not hijack `responding_to`. Added `routine::tests::raw_reed_gift_cannot_clear_or_shorten_active_space_until`.
4. **Bound `Routine::people` at `MAX_KNOWN_PLAYERS = 64` with deterministic legacy migration (`crates/elnath_sim/src/routine.rs`, `crates/elnath_sim/src/simulation/persist.rs`, `crates/elnath_sim/src/atlas.rs`, `crates/elnath_sim/src/simulation/tests.rs`):** Added `pub const MAX_KNOWN_PLAYERS: usize = 64`, deterministic eviction by `(responding_to == Some(slot), last_seen, slot)` protecting the actively attended player when avoidable, `Routine::valid` cap enforcement, and legacy checkpoint/atlas migration (`Routine::people_entries_valid`, `Routine::trim_known_players`, `RegionDelta::trim_known_players`) that validates all per-entry invariants before deterministically trimming pre-cap `65+`-relationship saves to `64`. Added `routine::tests::known_players_are_bounded_with_deterministic_eviction_and_round_trip` and `simulation::tests::legacy_checkpoint_with_over_cap_known_players_migrates_deterministically`.
5. **Wire `MECHANICS_LOCK.md` #8 lazy trust decay floor `2` through simulation and HUD (`crates/elnath_sim/src/social.rs`, `crates/elnath_sim/src/routine.rs`, `crates/elnath_sim/src/simulation/step.rs`, `crates/elnath_client/src/hud.rs`):** Added `TRUST_DECAY_PER_DAY = 1`, `TRUST_DECAY_FLOOR = 2`, pure integer `const fn decayed_trust`, O(1) `effective_trust` on `Relationship`/`Bond`/`Routine`, `Routine::goodwill_at(day)`, lazy on-interaction decay materialization (`trust_decay` omitted when zero for legacy save parity), and updated `hud.rs` (`standing` and `bond_key`) so both rendered HUD trust and HUD cache keys read `person.effective_trust(day)`. Added `social::tests::lazy_trust_decay_floors_at_two_and_never_raises_low_trust` and `hud::tests::standing_and_bond_key_reflect_lazy_trust_decay`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_core -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim -- --test-threads=4` | 321 | 0 | 15 (`#[ignore]` opt-in release/perf/long-horizon suites) |
| `cargo test --locked -p elnath_client hud -- --test-threads=4` | 16 | 0 | 0 (628 filtered out) |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 0 new findings, 175 total vs. 179 baseline) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings, verified after Commit 2) | 0 | 0 |

### `elnath_sim` Breakdown (321 passed, 0 failed, 15 ignored)

- `lib` unit tests: 150 passed, 0 failed, 2 ignored (includes all 10 Wave Q1-C + blind-review remediation regression tests)
- `bin elnath` / `bin elnath_journal` / `doc-tests`: 0 passed, 0 failed, 0 ignored
- Integration suites: `atlas` (25), `atlas_codec` (4, 1 ignored), `atlas_profile` (3, 1 ignored), `crafting` (16; includes `pre_market_checkpoints_keep_numeric_actor_stamps_and_exact_bytes`), `deterministic_race_invariants` (9, 1 ignored), `economy_stress` (4, 1 ignored), `expedition` (17), `flooded_border` (6), `hitbox` (9), `inspection` (3), `living` (5; includes `dialogue_only_repeats_plaza_news_to_a_confidant` and `directed_standing_hearsay_and_events_survive_a_checkpoint`), `market` (3), `nav_routes` (5), `npc_memory_and_markets` (6, 1 ignored; includes `hot_paths_allocate_zero_heap_once_warm` and `simulation_preserves_legacy_bytes_and_persists_memory_and_order_book`), `npc_replay` (11), `race` (2), `region_sim` (20), `seed_sweep` (2, 1 ignored), `session` (11), `sim_perf` (1, 7 ignored), `worldgen_invariants` (3), `worldgen_sim` (1), `xr_bridge` (5)

### `elnath_client` HUD Breakdown (16 passed, 0 failed, 0 ignored)

- `bin elnath_client` (`hud` filter): 16 passed, 0 failed, 0 ignored (includes `hud::tests::standing_and_bond_key_reflect_lazy_trust_decay` and `hud::tests::steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites`)

## Performance & Good Coding Practices Pass

- **Zero floats / zero wall-clock:** All new simulation logic (`step_npc_gossip`, `walk_budget_mm`, `advance_dormant_xz`, `is_fresh_wordable_news`, `evict_known_player`, `trim_known_players`, `decayed_trust`, `effective_trust`) uses pure integer arithmetic and simulation ticks/days.
- **Zero hot-path heap allocations:** `step_npc_gossip` reuses `ResidentMemoryBank::gossip_scratch`, `fast_forward` reuses `Crowd::gossip_positions` and only queries `Terrain::spawn` on `GOSSIP_INTERVAL_TICKS` boundaries when a resident moved, `decayed_trust` / `effective_trust` is O(1) `const fn` with zero per-tick scans, and `Routine::people` is strictly capped at `MAX_KNOWN_PLAYERS = 64`. Both `npc_memory_and_markets::hot_paths_allocate_zero_heap_once_warm` and `hud::tests::steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites` passed with 0 heap allocations.
- **Hotpath linter:** `tools/lint_hotpaths.py` reports 175 findings (0 new findings vs. 179 baseline).
- **Save compatibility:** `248fc13` legacy region and atlas fixtures remain byte-identical (`crafting::pre_market_checkpoints_keep_numeric_actor_stamps_and_exact_bytes`), legacy `65+`-relationship saves migrate deterministically on `Simulation::restore` and `Atlas::restore` while rejecting malformed entries before trimming, new optional `Relationship` fields (`trust_decay`, `last_shared_news`) use `#[serde(default, skip_serializing_if = ...)]`, and `tools/audit_save_compat.py --check-repo` passed with 0 errors.

## Callers checked

- `crates/elnath_sim/src/simulation/step.rs` (`Simulation::fast_forward`, `Simulation::step_with_decisions`): exercised by `active_stepping_and_fast_forward_produce_identical_npc_memories`, `fast_forward_gossip_respects_partial_interval_from_tick_299_to_300`, `fast_forward_gossip_tracks_moving_residents_across_gossip_boundaries`, `fast_forward_gossip_respects_uneven_terrain_elevation`, `atlas`, `living`, `npc_memory_and_markets`, and `economy_stress`.
- `crates/elnath_sim/src/dialogue.rs` (`Simulation::shared_news`, `Simulation::reply`): exercised by `unrelated_later_shared_news_never_permanently_shadows_active_offer`, `shared_news_stops_repeating_when_favours_saturate_at_u32_max`, and `living::dialogue_only_repeats_plaza_news_to_a_confidant`.
- `crates/elnath_sim/src/routine.rs`, `crates/elnath_sim/src/simulation/persist.rs`, and `crates/elnath_sim/src/atlas.rs` (`Routine::receive`, `Routine::fill`, `Routine::meet`, `Routine::sell`, `Routine::chat`, `Routine::valid`, `Routine::trim_known_players`, `Simulation::adopt`, `Atlas::restore`): exercised by `raw_reed_gift_cannot_clear_or_shorten_active_space_until`, `known_players_are_bounded_with_deterministic_eviction_and_round_trip`, `legacy_checkpoint_with_over_cap_known_players_migrates_deterministically`, `living`, `crafting`, `region_sim`, `atlas`, and `economy_stress`.
- `crates/elnath_sim/src/social.rs` (`decayed_trust`, `Routine::effective_trust`, `Routine::goodwill_at`, `Routine::hear`): exercised by `lazy_trust_decay_floors_at_two_and_never_raises_low_trust` and `living`.
- `crates/elnath_client/src/hud.rs` (`standing`, `bond_key`, `refresh`): exercised by all 16 `elnath_client` `hud` tests including `standing_and_bond_key_reflect_lazy_trust_decay`.
- Cross-crate callers in `crates/elnath_net/src/server.rs` (`help_line`) and `crates/elnath_net/tests/private_news.rs`: verified statically (`elnath_net` left untouched).

## Limitations

- Headless simulation and HUD unit test verification only: no GPU render run or human playtest was performed.
- `elnath_net` integration binaries were not executed in this slice; cross-crate runtime checks will execute in wave rollup CI.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched for the wave rollup.
