# Portals between neighbouring navigation bakes

- Date: 2027-01-02 JST
- Tested commit: 06eb750e777e67ccea3d504e12de955434e018cb
- Base: `main` at 436063cf0f09bcee0d6a5951a6416b30faed0a5d
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

`seam(a, b)` intersects the border runs of two bakes that share an edge. Each `Portal` is a run of samples walkable on both sides that joins one island of each region.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_worldgen -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_worldgen -- --test-threads=2` | 122 (11 targets and doc tests) | 0 | 6 ignored, opt-in |
| `cargo test --locked -p elnath_sim --test seed_sweep -- --test-threads=2` | 4 | 0 | 3 ignored, opt-in |
| `cargo test --locked -p elnath_sim --test seed_sweep -- --ignored --exact sixty_four_seeds_open_a_seam_from_nine_regions_each --nocapture` | 1 (576 regions) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |

`nav_bake` had 18 passes, 7 of them new. `zero_drift` passed 4, so its pinned hashes did not move.

## Sweep result

The spawn's island has a portal into at least one of four neighbours in all 64 home regions and in all 576 regions of the 3x3 grids. There were no exceptions. The two seeds listed as flooded homes are among them. Heights and water were equal at every shared edge sample checked.

The 576-region run took 30.6 s in a debug build while other work was running. It is not a benchmark.

## Limitations

- A bake holds no heights, so `seam` cannot reject unequal ground. `check_seams` compares heights from the regions. `seam` itself rejects unequal water for schema 1 only, because wide terrain margins stop at the region boundary.
- `seam` trusts the island labels it is given. Verify imported grids first.
- Only tests call it. Residents do not route across regions, and crossings are not gated by it.
- A portal shows that a neighbour can be entered on foot, not that its settlement can be reached.
- Other ignored tests, including the known-failing 576-region material sweep, were not run. Other `elnath_sim` test targets, `elnath_net` and `elnath_client` were not tested. There was no GPU run or human playtest.
