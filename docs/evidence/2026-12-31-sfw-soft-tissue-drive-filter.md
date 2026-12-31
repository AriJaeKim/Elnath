# 15 ms soft-tissue drive lag and finite-state commit

- Date: 2026-12-31 JST
- Tested commit: 3295b76fdc85f431fda8fc0983f2c2ae5089119e
- Base: main at 4a714eed0585fcf9016aab6f10c3ad7f4d6cdd01
- Host: Windows 11 desktop, CPU only. Debug tests and Clippy, release timing. No GPU run and nobody played it.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --bin elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client secondary::soft_tissue:: -- --test-threads=2` | 40 | 0 | 1, the release timing below |
| `cargo test --release -p elnath_client --bin elnath_client drive_filter::tests::advance_cost -- --ignored --nocapture --test-threads=2`, 3 runs | 3 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |

## Measurements

Stop jerk is the largest third difference of a region's spring offset after the stop. Both columns compare the 15 ms lag with the same code and the lag set to zero.

| Fixture | Peak stop jerk lower by | Added peak lag | Peak travel kept |
|---|---|---|---|
| Three ticks of 40 m/s² drive, springs only | 32.3 to 39.9% | 1 tick | not recorded |
| 5 m/s to a dead stop, through the clock and solver | 33.7 to 41.4% | 1 tick | 88.9 to 92.8% |

Release `advance_slice`, 20,000 calls per variant on one avatar: p95 without the lag 0.0031 to 0.0032 ms, with it 0.0032 to 0.0033 ms, 0.0001 ms added in each run.

The other new tests cover exact rest, unchanged state bits after `NaN` and infinite drive or step, a bit-identical 60-tick continuation from tick 119, mirrored thigh masks and CPU against the Rust model of the shader within 0.1 mm, and authored travel caps. The earlier hitch, pop and teleport tests pass unchanged.

One earlier run failed `gpu_soft_tissue_sleeps_without_buffer_uploads_and_wakes_on_motion`: the lag's first snap threshold, 1e-4 m/s², was below the clock's noise at rest and kept the avatar awake. The threshold is now 2e-3 m/s².

## Callers checked

`soft_tissue::animate` calls `Solver::advance_slice`, which calls `Tissue::tick`, `Tissue::coast`, `Tissue::forget` and `Tissue::reset`. The soft-tissue app tests run `animate` on CPU and GPU-path fixtures through sleep, wake, far LOD and held clocks. `Solver::settled` now asks the lag as well as the springs. `secondary/contact.rs` is unchanged, and no simulation or replay file changed.

## Limitations

- No GPU capture, pixel comparison or human review of the softer motion.
- A stop now moves tissue 7 to 11% less at its peak in the solver fixture.
- The finite check covers the drive, step, lag and springs. A broken pose still resets the solver to rest through the clock, as before.
- No allocation counter was run. The new code uses fixed arrays only.
