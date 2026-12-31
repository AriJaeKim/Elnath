# Cloth sweep-and-prune and allocation-free skin updates

- Date: 2026-12-31 JST
- Tested commit: 844f47fdcbbefa1d00fc817d66219e2403a9da49
- Base: main at 1cd9a96927bdd4d3cfda53ed0d3d02c5ebbf2a81
- Host: Windows 11, CPU only, debug test builds, other Cargo jobs running on the host

`CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` were set for the Cargo commands.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | none |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2 --nocapture` | 263 | 0 | 4 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | none |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | none |

## Swept-pass parity and pair checks

`sweep_and_prune_matches_the_all_pairs_pass_bit_for_bit` runs 240 steps of each sweep on two cloths. One uses sweep-and-prune and cached normals. The other scans every pair and recomputes every normal and box. After each step the node positions and previous positions, `stats`, `ccd_left`, `pin_lag_m`, put-back counts and CCD call counts are equal. The pruned cloth made no heap allocation inside `Cloth::step`.

| Sweep | Box pair checks, all pairs | Box pair checks, pruned | Reduction |
|---|---|---|---|
| Walk | 179,676 | 147,146 | 18% |
| KneeLift | 1,576,890 | 1,056,208 | 33% |
| ArmRun | 2,752,623 | 2,020,150 | 27% |
| ArmDodge | 2,521,533 | 1,524,245 | 40% |

## Comparison with the base code

A temporary test, not committed, ran on the base files and on the changed files with `--config profile.test.package.elnath_client.opt-level=3`. It hashed node history and `stats` after each of 240 steps. All four hashes matched between base and change. It took the step p95 of seven runs and the table shows the median, with the range.

| Sweep | Base p95, µs | Changed p95, µs |
|---|---|---|
| Walk | 1,760 (1,718 to 1,786) | 1,764 (1,726 to 1,787) |
| KneeLift | 3,439 (3,251 to 3,866) | 3,276 (3,255 to 3,488) |
| ArmRun | 10,771 (10,198 to 11,417) | 11,396 (10,810 to 11,908) |
| ArmDodge | 6,537 (6,298 to 8,022) | 6,450 (6,375 to 6,499) |

The ranges overlap on every sweep, so no wall-clock gain or loss is shown. The timing runs preceded two edits in the tested commit, a length check in `node_moved` and a local binding in `Skin::update`.

## Skin update allocations

`a_warm_skin_update_never_allocates` counts allocations over 50 warm frames of a rigged, cloth-wearing fixture. Emptying the scratch buffers before every frame gives 300. Keeping them gives 0. The offset buffer is equal in both runs on every frame. The same temporary comparison ran on the base `render.rs`: 300 allocations, and the same hash of the 50 offset buffers as the change.

The measured window stops at frame 120. Nothing drains Bevy's asset-event queue in this fixture, so a later frame can grow it.

## Callers checked

- `Cloth::step`, from `Skin::update`: the parity test, the `secondary::cloth` tests and `steps_and_display_never_allocate_once_warm`.
- `Cloth::sweep_layers` and `sweep_pass`, from `substep`: the swept-contact tests.
- `Cloth::pair_layers`, from the layer ordering and gap passes: the `secondary::cloth` layer tests.
- `Cloth::put_back_pair`, `give_way` and `lift`: they are also called outside a swept pass by `put_back_moves_pins_only_once_free_nodes_are_not_enough`.
- `Skin::update`, from `render::animate`: the `secondary::render` tests.
- `Clock::advance_with` has only test callers now, so it and `Batch` are `#[cfg(test)]`.

## Limitations

No release build, GPU run or human playtest. The slowest arm-run cloth step is still over the 8.33 ms budget. Only the x axis is pruned.

## Rebase provenance

- Rebased onto `origin/main` `56d133c0aec6f1fbe12ef2b36be9371bf8a42f96` (Commit 1 rebased SHA: `d8df6dc6`).
- Resolved only generated `docs/ARCHITECTURE_MAP.md` by rerunning `python -I -B tools/generate_architecture_map.py`; verified `generate_architecture_map.py --check`, `audit_privacy.py`, and `git diff --check origin/main..HEAD` all pass on the rebased head.
- Verified `git diff 844f47fd d8df6dc6 -- crates/elnath_client/src/secondary/` is empty (all three changed Rust files are bit-identical to tested commit `844f47fd`, and `1cd9a969..56d133c0` touched zero files under `crates/elnath_client/src/secondary/`). Cargo tests were not rerun after this map-only rebase.
