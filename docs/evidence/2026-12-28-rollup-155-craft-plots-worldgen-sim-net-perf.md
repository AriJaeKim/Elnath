# Craft choices, tea plots, settlement search and server work

- Date: 2026-12-28 JST
- Tested commit: `1e1c2884bc0480e73d2fc7453c99387297c9c255`
- Base: `main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows, CPU only, unoptimized dev and test profiles with debug info off

## Inputs

Each remote tip matched the reviewed object ID before merging. The six merges used `--no-ff` with `rerere` off, in this order, without conflicts. The tested commit adds the refreshed indexes, the regenerated map and new key counts in `tools/test_audit_locales.py`. The next commit adds only this report.

| Source branch and slice evidence | Verified tip |
|---|---|
| [Craft choices and tea plots](2026-12-27-client-holistic-craft-stepoption-and-tea-plots.md) | `2a0755a1dbbcfe08c2cf3e553ede4fc34c5c9bca` |
| [`feat/worldgen-perf-settlement-search-prune`](2026-12-28-worldgen-perf-settlement-search-prune.md) | `bd6ac36567fa333a37edae9020e0fbaed85df3a9` |
| [`feat/sim-polymath61-bounded-maker-rankings`](2026-12-28-sim-polymath61-bounded-maker-rankings.md) | `0780fc936a541a6371ea8140d7c62b8c2fe9bacb` |
| [`feat/sim-perf-stream-persist-and-ledger`](2026-12-28-sim-perf-stream-persist-and-ledger.md) | `25c5acd3e0a2b31d85f3a337a1750cdcc4875cc3` |
| [`feat/net-perf-store-retry-and-checkpoint-hygiene`](2026-12-28-net-perf-store-retry-and-checkpoint-hygiene.md) | `c7870e8534fe69b4065199796f71cc2d4a50b916` |
| [`feat/sim-net-perf-board-cache-and-dormant-trim`](2026-12-28-sim-net-perf-board-cache-and-dormant-trim.md) | `f44b720df7d4590e9071ee2d8de9930179f31349` |

The craft slice branched before PR #153. The merged code differs from the base in 37 files, all from the six slices, and deletes none. Besides the two panels and their locale files, that slice makes two constants public in `craft_session.rs` and adds `MasteryView::phase_allows` and the reheat window to `simulation/mastery.rs`.

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Before each command the runner required RAM at or below 85% and CPU at or below 95%. The highest readings were 74% and 79%. A dependency warm-up on the merged tree was stopped before this run and is not counted.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=1` | 1,018 in 82 targets | 0 | 38 marked ignored |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1,112 | 0 | 9 marked ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0), 251 base and 238 panel keys per locale | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 431 | 1 import error (exit 1) | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | 0 | 0 |

The Python error is `tools/test_textures.py`, which needs Pillow. This host does not have it, and CI excludes that file for the same reason. No texture, texture generator or avatar changed in this rollup.

Output SHA-256: four-crate tests `7eab935940bc87ea5ac5b23a23b68f55e82169eb72d54b0926f587c4c0b28116`, client tests `bb1c15b461e2db749bf1d1628e031d33de8dcd86622df692334be77d0a786781`, Python tests `f6bdbed5cd36915053c175a1501c1b0a2f6cf2642d83c3f8639f670cec7e3c36`.

## Callers checked

- The craft panel filters options through `MasteryView::phase_allows` and submits through `QueuedIntent`. Ten panel tests and 12 `mastery_craft` tests passed. The locale audit test now expects 41 craft keys (was 29) and 27 plots keys (was 26).
- The plots panel compares `TeaPlot` copies and measures reach in solo play. Eight panel tests and eight `plots` tests passed.
- `generate` and `generate_constrained` both reach `Site::find`. The hash pins for 64 regions and all four `zero_drift` tests passed.
- `stall_turn` and `decide` share one `WorkshopRound` in active stepping and dormant catch-up. The market tests compare it with the former peer scan.
- `Atlas::save`, digest misses and `region_deltas_json` stream residents. The four `atlas_codec` seed checks passed with their pinned digests.
- `CommitWorker` calls `PgStore::commit_attempt`. Contract tests call `PgStore::commit`. The indexes named `commit` for the worker path and now name `commit_attempt`.
- `ZoneServer::publish` refreshes one `RegionalListing` per active region. The three `board_cache` tests passed, including Protocol 13 byte parity.

## Limitations

Operation counts and timings are in the slice reports and were not measured again. The 38 ignored tests in the four crates include eight that need a live PostgreSQL server. No hidden GPU run, GPU timing, visual inspection or human playtest was performed. The client's integration test targets were linted but not run. Connected play cannot show tea plot reach because Protocol 13 omits plot coordinates. A power loss on Windows can still lose the rename of a synced file. Independent review of the combined head is outside this run.
