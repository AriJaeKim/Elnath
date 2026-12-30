# Hotpath audit ranks 2 to 4: locomotion probes, paving grid, prop batches, kawaii limits

- Date: 2026-12-30 JST
- Tested commit: 54d1e91ba0647126ea40a07fcd69f8d4e3c7ae98
- Base: main at f31544ede84639d7cc737737aadcf90433847c76
- Host: Windows 11, debug test profile, no GPU run

## Changes

- `locomotion.rs`: each foot reuses its ground probe where the point is unchanged, each contact shadow is written once, and `Skeleton` caches the hips parent inverse at `bind`.
- `scenery.rs`: `Paving::finalize` indexes slabs in a 4 m grid, with a linear fallback. Static street props are merged into one mesh per finish. Banners stay separate.
- `secondary/kawaii.rs`: `Limits::project` takes the rest length and cone cosine once, and rotates the chest-plane point only for chains with a side.
- `live.rs`: test change only. `stream_furnishes_the_streets_within_the_entity_budget` now expects individual banners and merged still props, and checks vertex and `NotShadowCaster` counts.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client locomotion:: -- --test-threads=2` | 114 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client scenery:: -- --test-threads=2` | 18 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary::kawaii:: -- --test-threads=2` | 11 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary::spring:: -- --test-threads=2` | 28 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=2` | 1348 | 0 | 9, ignored by their own attributes |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors | 0 | 0 |
| `git diff --check origin/main HEAD` | pass, exit 0 | 0 | 0 |

`CARGO_BUILD_JOBS=2` was set for the Cargo commands.

## Pose and probe comparison

A temporary test, not committed, posed the test rig on a synthetic uneven 9 by 9 height map with one paving slab, before and after the `locomotion.rs` change. It ran before the rebase, against `locomotion.rs` from 53a4ac8b7088ee1c3f192e7fa5c28bc28ea758fb. Both versions gave the hash `e64987011066e847` over all posed joints and both shadows for 576 frames (6 states of 96 frames).

| State | Ground probes per rig per frame, before | After |
|---|---|---|
| idle | 61.0 | 44.9 |
| walk | 56.7 | 36.7 |
| coasting | 70.2 | 63.0 |
| run | 58.0 | 34.9 |
| turned (yaw 1.3) | 56.1 | 29.1 |
| airborne (air 0.6) | 55.8 | 42.5 |

## Callers checked

- `locomotion::pose` through `Gait::advance`: the `locomotion::` tests and the comparison above.
- `Paving::height`: `finalized_paving_matches_the_linear_scan_in_town_and_wilds` compares the bits of linear and finalized lookups over town and wilds points, slab edges, pool rims and non-finite input.
- `scenery::spawn` and `furnish`: the `scenery::` tests and `stream_furnishes_the_streets_within_the_entity_budget`.
- `kawaii::Limits::project` from the spring solver: the `secondary::kawaii::` and `secondary::spring::` tests.

## Limitations

- No frame-time benchmark, GPU run, capture or human playtest.
- Merged lamps and planters are culled as whole-town meshes, so frustum culling no longer drops them one by one. The saved draws have not been weighed against this.
- The probe counts come from one synthetic ground and the test rig, not from a shipped character.
- The paving grid repeats the layout of `ShelterGrid` in `atmosphere.rs`. The two do not share code.
- The kawaii axis now multiplies by the reciprocal. One rest vector is compared bit for bit (see Round 2).

## Round 2 review fixes

- Date: 2026-12-29 JST
- Code commit: 54018183e0b636707656f357c5878701956c8a2b
- Tested head: f47ffa2a873e68661d42e1089496daef0d811042. It adds only the regenerated `docs/ARCHITECTURE_MAP.md`.

### Changes

- `locomotion.rs`: a foot outside IK sizes its contact shadow by the unsmoothed plant weight again. The pose comparison above did not cover a partial landing.
- `secondary/kawaii.rs`: the rest axis is `rest * (1.0 / length)`, the rounding `try_normalize` uses.
- `live.rs`: test only. Merged prop positions and normals are compared with each `prop.pose()`, within 1e-3.

Both new unit tests failed before their fixes. The prop test failed with `transformed_by` removed from `scenery::furnish`.

### Commands

| Command | Tested at | Passed | Failed | Ignored |
|---|---|---|---|---|
| `cargo fmt --all -- --check` | f47ffa2a | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | 54018183 | pass, exit 0 | 0 | 0 |
| `cargo test ... locomotion:: -- --test-threads=2` | f47ffa2a | 115 | 0 | 0 |
| `cargo test ... scenery:: -- --test-threads=2` | 54018183 | 18 | 0 | 0 |
| `cargo test ... secondary::kawaii:: -- --test-threads=2` | 54018183 | 12 | 0 | 0 |
| `cargo test ... secondary::spring:: -- --test-threads=2` | 54018183 | 28 | 0 | 0 |
| `cargo test ... live:: -- --test-threads=2` | 54018183 | 153 | 0 | 1 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=2` | 54018183 | 1350 | 0 | 9 |
| `python -I -B tools/generate_architecture_map.py --check` | f47ffa2a | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | f47ffa2a | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | f47ffa2a | pass, 0 errors | 0 | 0 |
| `git diff --check f31544ede84639d7cc737737aadcf90433847c76` | f47ffa2a | pass, exit 0 | 0 | 0 |

`CARGO_BUILD_JOBS=4` was set. The first `locomotion::` run at 54018183 stopped with rustc exit 101 before any test ran. No diagnostic was captured, and the rerun passed. The architecture map check failed at 54018183 because the map was stale.

## Rebase onto d91f3db8

Rebased code commit 84b8e5e62c228603bc7e4fa44c42987f93146ca8 is byte-identical to f47ffa2a873e68661d42e1089496daef0d811042 in locomotion.rs, scenery.rs, secondary/kawaii.rs and live.rs. The full client suite at 54018183 passed with 1,350 passed, 0 failed and 9 ignored. Only the architecture map changed between that run and f47ffa2a. Rust tests were not rerun after the disjoint rebase onto d91f3db8.
- **Rebase onto PR #194:** Rebased onto `d461beed368f6d4f8936ec732afb95d6890ba59a` (disjoint from `locomotion.rs`, `scenery.rs`, `secondary/kawaii.rs`, and `live.rs`); rebased code commit `7cd007f7cc3417b16fff68b5e844ffaac511ab39` is byte-identical in those files to tested commit `f47ffa2a873e68661d42e1089496daef0d811042` (1,350/0/9 passed; Rust tests not rerun after rebase).
