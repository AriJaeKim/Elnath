# Min-cut audit of fragile town approaches

- Date: 2026-12-31 JST
- Tested commit: c795bb213906aadb6462f2c12e7d9fe34d9d5c1d
- Base: main at 00135c3 (#214)
- Host: Windows 11, Intel Core i7-11370H, debug (unoptimized), CPU only, no GPU run

## Commands

Every Cargo command ran with `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_worldgen --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_worldgen -- --test-threads=2` | 115 | 0 | 6 ignored by existing `#[ignore]` attributes |
| `cargo test -p elnath_worldgen --lib -- --test-threads=2 --nocapture 24_towns` | 1 | 0 | 49 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |

## 24-town oracle

The oracle removes each walkable sample in turn and floods from the plaza. The warning is `min_cut < 2`. The towns are the first 24 seeds with a plaza at region (0, 0), skipping the paper fixture seed 42.

| Variant | Approaches | Fragile | False positives | False negatives |
|---|---|---|---|---|
| As generated | 152 | 0 | 0 | 0 |
| Moat around the plaza with one east ford | 152 | 152 | 0 | 0 |
| Same moat, ford samples passed as gated | 152 | 0 | 0 | 0 |
| Moat with an east and a west ford | 152 | 0 | 0 | 0 |

That is 608 comparisons with 0 disagreements. `min_cut_below_two_matches_single_removal_on_scrambled_grids` also checks 200 scrambled 7x7 grids at 3 endpoint pairs each.

The test asserts 152 comparisons in each variant, 608 in total, and that every variant returns the same road, entrance and plaza entries as the oracle.

## Directed arc flows

The arcs `i_out -> j_in` and `j_out -> i_in` now keep separate flows. The previous code stored one signed net flow for both. `min_cut_keeps_both_arcs_between_two_samples_across_three_paths` checks two 6x6 grids with a value of 3, matching an independent max-flow written for the search.

- Gated grid: the previous code returned 2, seen by running the test before the fix.
- Ungated grid: both arcs carry flow, but the previous code also returned 3. A random search found no ungated grid where netting changed the value. This is not a proof that none exists.

## Passes

- Performance: no shipped or per-frame caller. Each approach needs at most 8 augmenting breadth-first searches and 1 final failing search, so 9 BFS passes over a node-split 65x65 grid. No frame or generation timing was measured.
- Good coding practices: the analysis reads the nav bake only. It draws no simulation RNG and changes no journal, save, replay, intent or wire data.

## Callers checked

- `NavBake::approach_min_cut` is called by `audit_fragile_approaches`.
- `audit_fragile_approaches` is called only by `elnath_worldgen` tests. No generation path, client or sim code calls it.
- `elnath_sim` `simulation/civics.rs` and `simulation/wilds.rs` call `elnath_worldgen::classify_biome` and neither new function.

## Limitations

- The audit is **Tests only**. No shipped generation path runs it, so players see no change.
- Every generated approach tested was resilient. Fragile results come only from moats added by the test.
- Worldgen records no bridge, ford or gate, so any walkable sample between the two ends counts as a crossing. Gated samples are a caller parameter.
- The paper fixture exemption matches region seed 42 at (0, 0), which is also the client's default region.
- A `min_cut` above 2 is not a count of separate routes.
- Blind review round 1 findings are addressed. No re-review has run on this head.
