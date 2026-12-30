# Bound ArmRun cloth stretch and measure the cloth hotpath

- Date: 2026-12-30 JST
- Tested commit: a348416ce2fe8f310f5c5a9d04a61f6d533e33b1
- Base: main at 464021418f831b127c6b37e7364b5d750c11eb53
- Rebase onto `3d9e12f4` merged only the index docs and regenerated `docs/ARCHITECTURE_MAP.md`.
- `crates/elnath_client/src/secondary/cloth.rs` is byte-identical to Round 2 commit `a348416c` (`secondary::` debug 241 passed, 0 failed, 2 ignored).
- The debug, clippy and ArmRun elongation results are from the tested commit. The release test run and the cost table are from f8396421, before the early-exit layer scan and the non-finite guards, and were not rerun.
- Host: Windows 11, x86-64, Intel Core i7-11370H, CPU only; debug and release as listed

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 241 | 0 | 2 ignored |
| `secondary::cloth:: --test-threads=2` on the release test binary (f8396421) | 71 | 0 | 1 ignored (benchmark) |
| `secondary::cloth::tests::cloth_cost --ignored --nocapture` on the release test binary (f8396421) | 3 runs before, 3 after | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors | 0 | 0 |
| `git diff --check 464021418f831b127c6b37e7364b5d750c11eb53` | pass (0) | 0 | 0 |

## ArmRun elongation

240 fixed steps, both halves of every cell, `material_percentiles`: solver-state elongation pooled over all panels. The "Before" column is the base solver as first recorded and was not rerun.

| ArmRun, material solve | Before | After |
|---|---|---|
| p99 weft | 16.65% | 4.20% |
| p99 warp | 5.36% | 2.48% |
| Largest weft | 35.36% | 29.70% |
| Largest warp | 32.98% | 22.80% |
| p95 shear, absolute cosine | 0.111 | 0.137 |

Shear is worse on ArmRun, and single links are still drawn well past 6%. The new assertion bounds only the 99th percentile.

| Other fixtures, p99 weft / warp | Before | After |
|---|---|---|
| run | 1.09% / 0.33% | 1.09% / 0.33% |
| jump | 1.18% / 0.31% | 1.60% / 0.31% |
| dodge | 2.56% / 0.40% | 2.55% / 0.56% |
| knee lift | 0.74% / 0.32% | 0.70% / 0.32% |

All stay under the existing 3% bound.

Crossings left at the end of a substep (`swept_contact_on_moving_layers`):

| Fixture | Before | After |
|---|---|---|
| Walk | 0 | 0 |
| KneeLift | 3 | 2 |
| ArmRun | 432 | 416 |
| ArmDodge | 1525 | 1552 |

The body clearance, tether, tear, residual and heap tests in `secondary::cloth::` pass, including ArmSwing.

ArmDodge ends with 27 more crossings than the base solver.

## Early exit and non-finite lengths

A `limit_strain` exit after moves that no layer scan has seen now runs one more round with a scan, so contacts and links answer that scan. Scanning at the `break` itself was tried first and failed five cloth tests (knee-lift residual up to 0.75 mm against a 0.01 mm bound, a kicked link at 1.18 of its cut length).

The worst kick (1.9 rad) now takes 29 layer scans, so `a_fit_scans_the_layers_a_bounded_number_of_times` allows 29 instead of 27.

`limit_strain`, `hold_links` and `hold_shown` leave a link or tether of non-finite length alone. `strain_limit_contains_a_broken_end_and_scans_layers_on_early_exit` checks one link and the early-exit scan.

## Cost

Measured on f8396421, without the extra round.

Microseconds per 1/120 s step, per display fit and per mesh upload. No heap allocations in any column. The two binaries ran alternately, with host CPU load about 37 to 43%. "Before" is the base solver with the same benchmark changes.

| Pose, column | Before run 1, 2, 3 | After run 1, 2, 3 | Median change |
|---|---|---|---|
| Rest, step | 0.12, 0.17, 0.17 | 0.21, 0.22, 0.17 | +0.04 |
| Running, step | 1420.07, 1873.03, 1818.20 | 1848.70, 1838.55, 1863.66 | +30.50 |
| Running, display fit | 48.98, 74.41, 70.33 | 72.59, 72.19, 73.51 | +2.26 |
| Running, upload | 23.54, 36.12, 34.41 | 34.77, 34.94, 35.44 | +0.53 |
| ArmRun, step | 3019.48, 3331.98, 3252.55 | 3643.94, 3539.85, 3514.94 | +287.30 |
| ArmRun, display fit | 656.59, 738.10, 709.76 | 756.57, 706.86, 704.40 | -2.90 |
| ArmRun, upload | 33.34, 37.79, 35.79 | 38.64, 35.65, 35.25 | -0.14 |

**No speedup was achieved.** Running cost is unchanged within the run-to-run spread, and ArmRun steps cost about 9% more for the added pass.

A change that carried each node into mesh space once in `Cloth::present` was tried and dropped: its upload column was 5 to 10 µs slower than the per-use transform in four of five alternated runs. Reusing the step's layer seats in `Cloth::guide` stays, with no measurable effect. A temporary timer build put most of the running step in fitting, mainly `relax_weave` and `clear_face`.

`cloth_cost` now times mesh upload and an ArmRun pose, and leaves out the test-only CCD audit. Its step numbers are not comparable with earlier evidence files.

## Callers checked

`Cloth::step` → `fit_solver` → `limit_strain` runs under the cloth tests above. `reseed` also reaches `fit_solver`, covered by the kick, tear and tether tests. `prepare_display` does not run the new pass. `Cloth::guide` callers (`step`, `reseed`, `prepare_display`) are covered by the same tests.

## Limitations

No GPU run, hidden or visible, and no human playtest. No shipped rig has a cloth sidecar. Timings come from the procedural pattern on one host that was running other work, not from a dressed rig or a frame capture. Cloth cost was not measured with the early-exit scan.
