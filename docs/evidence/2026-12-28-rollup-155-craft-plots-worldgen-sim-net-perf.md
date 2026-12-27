# Craft choices, tea plots, settlement search and server work

- Date: 2026-12-28 JST
- Tested commit: `23808f25e06cd2174729c55f259fa4ae89049de9`
- Base: `main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows, CPU only, unoptimized dev and test profiles with debug info off

## Inputs

Each remote tip matched the reviewed object ID before merging. The six merges used `--no-ff` with `rerere` off, in this order, without conflicts. Commit `1e1c2884bc0480e73d2fc7453c99387297c9c255` adds the refreshed indexes, the regenerated map and new key counts in `tools/test_audit_locales.py`. The tested commit adds the review fixes below. The next commit changes only this report.

| Source branch and slice evidence | Verified tip |
|---|---|
| [Craft choices and tea plots](2026-12-27-client-holistic-craft-stepoption-and-tea-plots.md) | `2a0755a1dbbcfe08c2cf3e553ede4fc34c5c9bca` |
| [`feat/worldgen-perf-settlement-search-prune`](2026-12-28-worldgen-perf-settlement-search-prune.md) | `bd6ac36567fa333a37edae9020e0fbaed85df3a9` |
| [`feat/sim-polymath61-bounded-maker-rankings`](2026-12-28-sim-polymath61-bounded-maker-rankings.md) | `0780fc936a541a6371ea8140d7c62b8c2fe9bacb` |
| [`feat/sim-perf-stream-persist-and-ledger`](2026-12-28-sim-perf-stream-persist-and-ledger.md) | `25c5acd3e0a2b31d85f3a337a1750cdcc4875cc3` |
| [`feat/net-perf-store-retry-and-checkpoint-hygiene`](2026-12-28-net-perf-store-retry-and-checkpoint-hygiene.md) | `c7870e8534fe69b4065199796f71cc2d4a50b916` |
| [`feat/sim-net-perf-board-cache-and-dormant-trim`](2026-12-28-sim-net-perf-board-cache-and-dormant-trim.md) | `f44b720df7d4590e9071ee2d8de9930179f31349` |

The craft slice branched before PR #153. Before the review fixes, the merged code differed from the base in 37 files, all from the six slices, and deleted none. Besides the two panels and their locale files, that slice makes two constants public in `craft_session.rs` and adds `MasteryView::phase_allows` and the reheat window to `simulation/mastery.rs`.

## Review fixes

- `PgStore` drops the connection when a prepared plan or statement is invalid (`0A000`, `26000`) and now returns a retryable `Unavailable`. It used to return a permanent `Rejected`. The world lock statement follows the same rule. `the_worker_commits_on_a_new_connection_after_a_statement_is_invalidated` checks both codes at the lock and at the receipt lookup: two attempts, one new connection, one receipt and three postings.
- `mastery::check` applies `MasteryView::phase_allows` to the current phase and temperature and refuses an option that does not fit. `a_delayed_quench_below_650_c_is_refused_and_changes_nothing` covers a quench that arrives after the piece has cooled.
- The feature catalog counts seven `living_seam` tests (was six).

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Before each command the runner required RAM at or below 85% and CPU at or below 95%. The highest readings during the test and Clippy runs were 76% RAM and 97% CPU; 3 of 677 samples were above 95% CPU. Clippy used its own target directory and ran beside the tests. Its check for other builds failed, so it may have overlapped another build on this host.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=1` | 1,020 in 82 targets | 0 | 38 marked ignored |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1,112 | 0 | 9 marked ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0), 251 base and 238 panel keys per locale | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | 0 | 0 |

The full Python discovery was not repeated on the tested commit, which changes no Python file. At `1e1c2884` it gave 431 passes and one import error in `tools/test_textures.py`, which needs Pillow. This host does not have it, and CI excludes that file for the same reason. No texture, texture generator or avatar changed in this rollup.

Output SHA-256: four-crate tests `0f0b763fa4dfc82f9c49b1f12317714215c91bf2a488f3df175b990ad1433306`, client tests `8fb42fcaf4d62ff00c21f637d32060ce9b560daace785431e5aaabcda71dead8`, locale audit tests `0ce593fbb947a03efb5038b70ac3804f750abafdccff262736430e7d51faea68`.

## Callers checked

- The craft panel filters options through `MasteryView::phase_allows` and submits through `QueuedIntent`. `mastery::check` applies the same filter to the live session. Ten panel tests and 13 `mastery_craft` tests passed. The locale audit test now expects 41 craft keys (was 29) and 27 plots keys (was 26).
- The plots panel compares `TeaPlot` copies and measures reach in solo play. Eight panel tests and eight `plots` tests passed.
- `generate` and `generate_constrained` both reach `Site::find`. The hash pins for 64 regions and all four `zero_drift` tests passed.
- `stall_turn` and `decide` share one `WorkshopRound` in active stepping and dormant catch-up. The market tests compare it with the former peer scan.
- `Atlas::save`, digest misses and `region_deltas_json` stream residents. The four `atlas_codec` seed checks passed with their pinned digests.
- `CommitWorker` calls `PgStore::commit_attempt`. It retries after an invalidated statement on a new connection. Contract tests call `PgStore::commit`. The indexes named `commit` for the worker path and now name `commit_attempt`.
- `ZoneServer::publish` refreshes one `RegionalListing` per active region. The three `board_cache` tests passed, including Protocol 13 byte parity.

## Limitations

A `living_rev = 1` recording that holds a mismatched craft option no longer loads. No shipped caller records at revision 1, no such recording is committed, and `StepOption::None` always fits. The statement retry was tested against the fake server, not a live PostgreSQL. Operation counts and timings are in the slice reports and were not measured again. The 38 ignored tests in the four crates include eight that need a live PostgreSQL server. No hidden GPU run, GPU timing, visual inspection or human playtest was performed. The client's integration test targets were linted but not run. Connected play cannot show tea plot reach because Protocol 13 omits plot coordinates. A power loss on Windows can still lose the rename of a synced file. Independent review of the combined head is outside this run.
