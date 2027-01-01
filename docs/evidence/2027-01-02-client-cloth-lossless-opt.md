# Bit-identical cloth step under 8.33 ms

- Date: 2027-01-02 JST
- Tested commit: 5055ea5653451c6f51dc72d73ae77506fe1b361b
- Base: main at f7efb8cf71ea32163b3f9ea579059af93db9b81b
- Host: Windows 11, Ryzen 7 7800X3D, CPU only, test builds, other jobs running on the host

`CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0` were set for the Cargo commands. The `opt-level=3` build also had `CARGO_PROFILE_TEST_DEBUG=0` and `CARGO_INCREMENTAL=0`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all --check` | pass, exit 0 | 0 | none |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | none |
| `cargo test --locked -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 270 | 0 | 5 ignored benchmarks |
| The same test binary built with `--config profile.test.package.elnath_client.opt-level=3` | 270 | 0 | 5 ignored benchmarks |
| `swept_step_cost --ignored --nocapture --test-threads=1`, `opt-level=3`, four runs each of base and change | 8 | 0 | none |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | none |
| `git diff --check` | pass, exit 0 | 0 | none |

Tests, clippy and benchmarks ran on the working tree just before the commit. The three Rust files did not change between those runs and the commit.

## Bit parity with the base

The benchmark test and its timers were added, uncommitted, to the base `cloth.rs` and `ccd.rs`. The test hashes node positions and previous positions, display positions, `stats`, put-backs, CCD calls and hits, `ccd_left` and `pin_lag_m` over 240 steps of 1/120 s. Base and change gave the same values in all eight runs.

| Value | ArmRun, base and change | ArmDodge, base and change |
|---|---|---|
| Hash | `a39d328fce7994fa` | `f664d24981b57e5b` |
| Layer scans | 1,434 | 625 |
| CCD calls, first and second pass | 44,891 and 14,827 | 53,285 and 24,741 |
| CCD hits, first and second pass | 1,857 and 2,504 | 4,197 and 8,057 |
| CCD calls ended by the whole-step box | 40,895 | 44,840 |
| CCD iterations | 866,246 | 2,079,605 |
| CCD calls that used the whole budget | 4,368 | 12,277 |
| `mend` sweeps | 1 | 0 |
| Fit retries | 22 | 1 |
| Strain rounds | 746 | 133 |

One counter differs by design. Ordered pairs within the 60 mm reach fell from 775,863 to 754,752 on ArmRun and from 670,222 to 665,609 on ArmDodge, because a layer pass that returns early no longer counts its pairs. Pair lists were built 624 and 478 times.

Committed tests, which need no base build:

- `skipped_fit_work_changes_no_bit` runs 180 frames of KneeLift, Jump, ArmRun and ArmDodge on two cloths. One lists every layer pair afresh, tests every capsule in the strain limit and runs every `mend` sweep. Hashes after each step, display pass included, are equal.
- `a_reused_stack_and_early_root_test_change_no_bit` compares 48,000 seeded CCD queries with a copy of the base search.
- `four_capsule_boxes_at_once_match_one_at_a_time` compares 20,000 points, some with a NaN side.
- `sweep_and_prune_matches_the_all_pairs_pass_bit_for_bit` and `steps_and_display_never_allocate_once_warm` still count 0 heap allocations in a warm step.

## Step time

Base and change alternated on the same host. Each run times 240 steps nine times and reports the median of the nine, in µs.

| Run | ArmRun p50 | ArmRun p95 | ArmRun max | ArmDodge p50 | ArmDodge p95 | ArmDodge max |
|---|---|---|---|---|---|---|
| Base 1 | 2,530 | 7,413 | 9,744 | 3,551 | 4,420 | 5,284 |
| Base 2, disturbed | 3,016 | 11,795 | 26,836 | 3,440 | 4,460 | 5,323 |
| Base 3 | 2,518 | 7,546 | 9,879 | 3,539 | 4,437 | 5,347 |
| Base 4 | 2,575 | 7,402 | 9,991 | 3,458 | 4,448 | 5,176 |
| Change 1 | 2,416 | 5,457 | 7,224 | 3,046 | 3,898 | 5,410 |
| Change 2 | 2,409 | 5,660 | 7,144 | 3,056 | 3,739 | 4,514 |
| Change 3 | 2,455 | 5,740 | 7,112 | 2,929 | 3,730 | 4,252 |
| Change 4 | 2,378 | 5,598 | 7,116 | 2,904 | 3,726 | 4,422 |

The slowest ArmRun step of each of the 36 timings of the change took 6,751 to 7,854 µs, under the 8,333 µs budget. On the base it took 8,639 µs or more. ArmDodge was under budget on the base too. Some ArmDodge timings of the change were over it: a max of 21,716 µs and a p95 of 12,251 µs in run 1, and a max of 8,844 µs in run 3. The slowest steps took 3.4 to 3.7 ms at their fastest, so this is read as host noise.

## Phase split

Each step does the same work every time, so the least of its nine timings drops most host noise. The cells are the median of the four runs, base → change, in µs. A phase includes any phase inside it: Substeps includes Sweep, and Step includes all but Display.

| Sweep | Phase | Mean | p50 | p95 | Max |
|---|---|---|---|---|---|
| ArmRun | Step | 2,646 → 2,330 | 2,178 → 2,040 | 5,970 → 4,441 | 7,806 → 6,154 |
| ArmRun | Substeps | 1,221 → 1,003 | 701 → 660 | 4,086 → 2,888 | 6,968 → 4,209 |
| ArmRun | Sweep | 588 → 389 | 24 → 21 | 3,450 → 2,310 | 6,374 → 3,650 |
| ArmRun | NodeFit | 20 → 16 | 18 → 16 | 25 → 22 | 30 → 33 |
| ArmRun | ProjectFaces | 1,118 → 1,092 | 1,166 → 1,140 | 1,494 → 1,405 | 1,942 → 1,704 |
| ArmRun | Retry | 59 → 56 | 0 → 0 | 370 → 420 | 1,384 → 1,197 |
| ArmRun | OrderLayers | 183 → 171 | 122 → 107 | 734 → 586 | 1,956 → 1,549 |
| ArmRun | LimitStrain | 168 → 106 | 106 → 60 | 840 → 606 | 1,334 → 856 |
| ArmRun | Mend | 9 → 8 | 3 → 3 | 27 → 26 | 70 → 60 |
| ArmRun | Display | 464 → 418 | 301 → 355 | 1,148 → 878 | 1,458 → 1,109 |
| ArmDodge | Step | 2,592 → 2,256 | 2,834 → 2,489 | 3,508 → 2,998 | 4,858 → 3,574 |
| ArmDodge | Substeps | 1,536 → 1,268 | 1,813 → 1,506 | 2,314 → 1,880 | 3,035 → 2,262 |
| ArmDodge | Sweep | 1,024 → 772 | 1,308 → 1,016 | 1,786 → 1,378 | 2,457 → 1,656 |
| ArmDodge | NodeFit | 16 → 13 | 16 → 12 | 22 → 16 | 26 → 18 |
| ArmDodge | ProjectFaces | 938 → 899 | 928 → 906 | 1,198 → 1,111 | 1,798 → 1,726 |
| ArmDodge | Retry | 5 → 3 | 0 → 0 | 0 → 0 | 1,189 → 814 |
| ArmDodge | OrderLayers | 151 → 132 | 146 → 134 | 222 → 192 | 1,612 → 1,009 |
| ArmDodge | LimitStrain | 36 → 22 | 1 → 1 | 114 → 72 | 1,302 → 878 |
| ArmDodge | Mend | 2 → 2 | 2 → 2 | 4 → 4 | 45 → 30 |
| ArmDodge | Display | 492 → 428 | 622 → 554 | 846 → 678 | 1,438 → 1,118 |

ArmRun p50 of the display pass rose from 301 to 355 µs while its mean, p95 and max fell. The cause was not found.

## What each change gave

- The whole-step box test and reused stack, in the swept pass, gave most of the gain on both sweeps.
- The capsule cull cut the strain limit by about a third on ArmRun.
- The `mend` exit never fired on these sweeps. The sweep counts are the same with and without it.
- Four capsule boxes at a time gave no measurable gain. Only 10 of 18 capsules are in use here and most walks stop early. In a switchable build, `clear_face` took 506 µs against 388 µs one at a time on ArmRun and 378 against 281 on ArmDodge, and `push_out` was slower in the node fit. The body sweep took 172 to 188 µs against 156 to 174 on ArmRun and 52 to 63 against 49 to 56 on ArmDodge. So those three test one box at a time. The clearance test in `fit` and the residual pass use four, where the two were level within noise.

## Callers checked

- `ccd::vertex_face_ccd` and `edge_edge_ccd`, from `Cloth::sweep_layers`: the swept-contact tests, the parity tests and the `ccd` tests.
- `Cloth::order_layers`, from `project_faces`, `limit_strain` and `mend`: the parity test and the `secondary::cloth` layer tests.
- `Cloth::pair_layers`, from `list_pairs` and the layer gap check: the same tests.
- `Reach`, from `step`, `prepare_display`, `fit`, `clear_face`, `meet_body` and `limit_strain`: the parity tests and the `secondary::cloth` tests.
- `threadfit::layer_gap`, from `order_layers` and the layer gap check: the `secondary::threadfit` tests.
- `Cloth::step`, from `Skin::update`: the `secondary::render` tests.

No file under `crates/elnath_sim` or `crates/elnath_net` changed, nor did the journal, saves or replay.

## Limitations

- The timings are from an optimized test build with debug assertions on and the crossing audit off. No release build was timed, nor any other CPU.
- The benchmark uses the procedural garment. No shipped rig has a cloth sidecar.
- The base hash comparison covers ArmRun and ArmDodge only. The instrumented base source is not committed.
- The crossings the pin bounds leave are unchanged: 5 on ArmRun and 27 on ArmDodge.
- No GPU run or human playtest.
- `main` gained #261, #263 and #264 after the base. This commit was not tested with them. A trial merge conflicts only in the generated `docs/ARCHITECTURE_MAP.md`.
