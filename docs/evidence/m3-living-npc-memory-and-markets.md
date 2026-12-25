# Wave 6C-Sim: Living NPC Episodic Memory, Spatial Gossip & Limit-Order Market Board

- Date: 2026-12-25 JST
- Tested commit: 6e889ca39cb308907caf3e8a7acf5e4ce41e53af
- Base: main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: secondary Windows 11 laptop, Windows 11, CPU only, debug build (`CARGO_BUILD_JOBS=2`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_core -p elnath_sim -- --test-threads=2` | 321 (`elnath_core`: 31; `elnath_sim`: 290) | 0 | 14 opt-in `#[ignore]` release profiles / soaks |
| `cargo test --locked -p elnath_sim --test npc_memory_and_markets profile_npc_memory_and_order_book -- --ignored --nocapture` | 1 | 0 | 6 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (`884` crates, `42` assets, `0` errors) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Performance & Good Coding Practices Pass

- **Legacy replay & save parity (100% bit-identical):** Untouched `ResidentMemoryBank` and `OrderBook` are empty by default and omitted via `skip_serializing_if` from `Simulation` checkpoints and `RegionDelta` (`RefOrBox<'a, T>` keeps `RegionDelta` compact with zero allocation when empty). All pinned digest suites passed unchanged: `atlas_codec` (seeds 0, 8, 42, 99), `sim_perf::half_a_minute_keeps_its_digests` (6 regions), `simulation::tests::economy_invariants::economy_horizons`, `market::empty_stall_keeps_legacy_region_and_atlas_bytes`, and `npc_memory_and_markets::simulation_preserves_legacy_bytes_and_persists_memory_and_order_book`.
- **Zero-allocation hot paths (verified via `tests/support/heap.rs`):**
  - `ResidentMemoryRing::record` (64 inserts with wraparound eviction + `prune_decayed`): **0 heap calls, 0 bytes**.
  - `ResidentMemoryBank::propagate_gossip` (16 residents, preallocated, 10 ticks and 1,000 ticks): **0 heap calls, 0 bytes** (`439.271 µs/tick` debug at 16 residents, running on 5 s / 300-tick cadence -> `< 1.5 µs` amortized per 60 Hz tick in debug).
  - `OrderBook::place_buy_order_into` sweeping 8 resting asks into a preallocated `fills` buffer: **0 heap calls, 0 bytes**.
  - `OrderBook` 2,000 alternating place+match ops (debug): **4.678 µs/op** (`2,011` heap calls / `451,824 B` from resting order storage).
- **Integer-only determinism & double-entry invariants:** Zero floating-point arithmetic in `npc_memory.rs` and `market.rs::OrderBook`. Per-account `coins + escrowed_coins <= u64::MAX` is enforced on `deposit_coins`, seller-credit pre-checks, `cancel_order`, and `check_invariants` (`order_book_prevents_coin_overflow_on_deposit_fill_cancel_and_tampered_restore`). Property test (`order_book_property_conservation_and_determinism_across_randomized_sequences`, 8 seeds × 500 ops = 4,000 randomized ops) verified exact coin conservation (`available + escrowed + fee_sink == constant`), exact item & maker-provenance conservation, `account_escrowed_coins == order_escrowed_coins`, uncrossed book, resident inventory cap enforcement, snapshot/restore round-trip equality, and repeated BLAKE3 digest equality.
- **No new dependencies:** `Cargo.lock` and `Cargo.toml` are untouched.

## Callers checked

- `crates/elnath_sim/src/simulation.rs`: `Simulation` exposes `npc_memories`, `order_book`, `record_npc_memory`, `propagate_npc_gossip`, `configure_order_book`, `deposit_market_coins`, `deposit_market_item`, and `submit_order_book_command`; fixed-tick `Simulation::step_with_decisions` runs spatial gossip at `GOSSIP_INTERVAL_TICKS` when `npc_memories` is non-empty; `Simulation::adopt` and `Simulation::delta` / `rebuild` validate and persist both subsystems. Exercised by `tests/npc_memory_and_markets.rs`.
- `crates/elnath_sim/src/atlas.rs`: `Atlas::restore` checks resident item ownership uniqueness across inventories, village stalls, and order books via `market::unique_ownership`. Exercised by `atlas::tests::atlas_persists_non_empty_npc_memories_and_order_book_and_rejects_cross_region_duplicates` (active + dormant `RegionDelta` round-trip and cross-region duplicate rejection), `tests/atlas.rs` (25 passed), and `tests/atlas_codec.rs` (4 passed).
- `crates/elnath_core/src/craft.rs`: `ItemKind` derives `PartialOrd, Ord` for canonical `BTreeMap` indexing (zero wire/digest change). Exercised by `elnath_core` unit tests (31 passed).
- No shipped binary (`elnath_client`, `elnath_server`, `elnath`) calls the new memory-ring or limit-order APIs yet.

## Limitations

- Headless CPU debug build on Windows only; no `--release` profile run was performed in this slice, and no GPU run or human playtest applies.
- `elnath_net`, `elnath_worldgen`, and `elnath_client` were intentionally left untouched for Wave 6C file disjointness and were not recompiled or tested here.
- Desktop UI, `RegionIntent` wire variants, `elnath_net` replication (`PROTOCOL_ID` bump), and final economy fee/cap tuning (`fee_bps`, `resident_inventory_cap`) remain open for follow-up slices and Ariel's economy decision.
- `Simulation::fast_forward` (dormant regions) does not run spatial proximity gossip because residents do not walk tick-by-tick while dormant.
