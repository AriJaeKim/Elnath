# Indexed precipitation shelter grid

Tested commit `3cf68b27da632106aec7214bc1284a8fa6737079` on base `3fc4fe9caf860a3084e08d0863effd6324f9ab01`. CPU tests on Windows, 2026-12-27 JST.

## Results

All **100,000** point queries matched the linear scan. On the same samples, the grid reduced calls to `RoofFootprint::occludes` from **2,025,852** to **56,297**. Both paths stopped at the first hit. The reduction was **97.221070%** (1,969,555 fewer tests), above the 75% target. This measures predicate calls only. Frame time and GPU output were not measured.

- The 6 × 4 settlement used generated buildings spaced 12 m apart. The seeded fixture covered 60,000 uniform positions, 20,000 eave and porch edges, 10,000 gable breaks and ridges, 5,000 distant points and 5,000 non-finite inputs.
- Across 10 warmed Night/Storm frames, `crate::heap::allocs` counted **0** allocations in `animate`. Each frame's visible particle IDs, transforms and streak flags matched an identical open-sky pool filtered with the linear scan. Each pool held 560 particles.
- Empty and overlapping roofs passed. The 10,000 m span used 64 × 64 cells and retained both endpoints. Region crossings replaced the shelter grid while reusing particles. Scene teardown removed the grid.

## Wiring

`stream` calls `atmosphere::spawn`, which supplies the same footprints to the sky-view bake on a cache miss and rebuilds `ShelterGrid` on every region load. Each 4 m cell stores a contiguous range of roof IDs. Long axes widen independently. The 1 mm padding applies only to candidate selection. Above the highest ridge plus the streak margin, the lookup returns no candidates. Otherwise, an in-bounds drop checks one cell with the original pitched-roof and porch predicate.

## Verification

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- atmosphere:: --test-threads=1` | 28 passed, 0 failed, 0 ignored, 930 filtered out |
| Test binary with `--exact atmosphere::tests::shelter_grid_matches_linear_scan_across_100k_samples_and_cuts_roof_tests --nocapture --test-threads=1` | 1 passed, 0 failed, 957 filtered out. Printed the counts above. |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 diffs |
| `git diff --check` against the pinned base | 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |

The read-only architecture map check reported drift. PR #149 owns the index updates. An additional `tools/lint_hotpaths.py --strict` scan flagged two existing `unwrap()` calls in clock selection and fleck mesh creation. Neither call changed.
