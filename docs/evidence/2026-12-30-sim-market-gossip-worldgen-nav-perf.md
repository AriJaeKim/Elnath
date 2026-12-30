# Market settlement, gossip strength, headline ranking and navigation labels

- Date: 2026-12-30 JST
- Tested commit: 92f4607a118c1d5b9d9b828323dd67278560c328
- Tested base: main at a9b14d0cd71153e60b8f17113f411d2291055fbc
- Host: Windows 11, rustc 1.100.1, debug, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

- All five Rust files are byte-identical to tested commit `92f4607a` (passed/failed/ignored: `elnath_sim` 602/0/21, `elnath_worldgen` 108/0/6).
- Only the index docs and regenerated `ARCHITECTURE_MAP.md` needed integration on `c81bc65f`. Full `elnath_sim` and `elnath_worldgen` CI runs on PR #204.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_worldgen --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_sim -- --test-threads=2` | 602 | 0 | 21 ignored |
| `cargo test --locked -p elnath_worldgen -- --test-threads=2` | 108 | 0 | 6 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (60 assets, 898 crates, 0 errors) | 0 | 1 inactive optional crate (`dyn-eq 0.1.4`) |
| `git diff --check origin/main` | pass, exit 0 | 0 | 0 |

The test totals sum every test binary, including doc tests.

## Callers checked

- `OrderBook::place_buy_order_into` and `place_sell_order_into`: the order book has tests only and no player-facing caller.
- `ResidentMemoryBank` gossip propagation (`propagate_pairs`): called through `propagate_gossip_with` from `simulation/step.rs` and `simulation/economy.rs`. The feature catalog marks buffered gossip as tests only. `cached_strengths_match_per_listener_evaluation` compares it with a reimplementation of the previous per-listener choice.
- `EditorialDesk::select_top_headlines`: used by daily and extra edition publishing, which `simulation/civics.rs` drives. `single_pass_ranking_matches_the_rescan` compares it with the previous rescan.
- `NavBake::bake_checked`, `verify` and `matches_region`, and `validate_landmarks`, `validate_landmarks_verified` and `solve_road_approaches`: `single_pass_labels_match_two_passes_over_seeds_and_grids` and the existing worldgen tests.

## Limitations

- No benchmark was run. The performance change is structural and no speedup is measured.
- The gossip oracle compares one speaker's deliveries over 256 random ring sets with every resident in earshot. It is not a proof.
- No GPU run or human playtest.
- Ignored tests were not run.
- `origin/main` moved after the branch was created, to c81bc65f67ce904775eea122769197b103c89c13. The gates ran on the branch without those commits.
