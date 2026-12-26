# Secondary physics and multi-skin regression checks

26 December 2026 JST. Code and tests at `826042fde5043196ab98d41ef68ba2550069600c`, based on `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`.

## CPU regressions

- **Sleeping springs.** A rotated parent at X = 5 m moves by ±0.1 mm after settling. The owner keeps its local translation and follows the parent globally. An animated intermediate joint keeps its own change. A 2 mm move wakes the chain.
- **Authored masks.** Two primitives 0.5 m apart use separate inverse-bind assets with equivalent matrices. Both hierarchy orders produce three bound regions, six moving vertices and identical per-vertex displacements. A conflicting instance sharing the first mesh and an incompatible skin without hips keep their original assets. One compatible group drives the avatar. The solver selects the group covering the most masked primitives with a valid pelvis driver.
- **Chest contact.** A sampled vertex moves 20 mm along the rotated outward axis at full referenced weight and 10 mm at half inline weight. The test changes weights after binding.
- **Procedural garment.** A 20 mm morph and 5 mm inward solved pressure move the chest capsule endpoint outward by 15 mm. The garment still uses a capsule approximation.

## Checks

The final Cargo invocations used an empty `RUSTC_WRAPPER`, two build jobs and zero debug info for the test and dev profiles.

| Command | Result |
| --- | --- |
| `cargo test -j 2 -p elnath_client --bin elnath_client secondary::` | 161 selected, 159 passed, 0 failed, 2 ignored release benchmarks, 0 measured, 723 filtered out |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --cached --check` | 0 whitespace errors |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 1, generated map stale. All four documentation indexes are deferred to rollup. |

CPU-only checks with synthetic fixtures. No GPU readback, avatar capture or human playtest was run. Rendered alignment and garment clearance on a dressed avatar remain unverified.

## Review Fix Verification

26 December 2026 JST. Tested code and tests at `cae0ff2908aff952016f3ff91cfe8614fd30b3a1`, based on `446eb16f3d479091ebc5d6ce2f495a1661053231`. Windows CPU tests used two Cargo jobs and zero test and dev debug info.

| Command | Result |
| --- | --- |
| `cargo test -j 2 -p elnath_client --bin elnath_client secondary::` | Exit 0, 166 selected, 164 passed, 0 failed, 2 ignored release benchmarks (`spring_cost`, `cloth_cost`), 0 measured, 723 filtered out |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | Exit 0, 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | Exit 0, 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | Exit 0, 0 findings |
| `git diff --check` and `git diff --cached --check` | Exit 0, 0 whitespace errors |
| `python -I -B tools/audit_provenance.py` | Exit 0, 58 assets and 898 crates audited, 0 errors |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 1, map still stale. Index regeneration remains deferred to rollup. |

Five new regression tests cover the review findings. In both hierarchy orders, a chest-only masked skin moves with an unmasked full-body driver, a shared garment follows the chest instance while the reordered head instance stays unchanged, and a hips-only palette admits just one of two conflicting chest binds.

The cloth tests compare displayed pins against the original capsules. A 20 mm forward chest morph preserves rear scarf clearance, and a 20 mm rear glute morph preserves front skirt clearance. The existing pressure test also checks that controlled calibration skips solved displacement while retaining the morph. The first suite exposed tension across the skirt seam. Tapering the rear pin shift at the sides fixed the failure on the focused and full reruns.

With a 1.3 mm breathing input and 2 mm fixed chest allowance, near cloth stayed asleep through the final 480 of 1,200 steps. Over 600 far frames the moving-seat control needed 9 fits and the corrected solver needed 1 on entry. A subsequent 20 mm morph triggered one more fit. The warmed step and display allocation test passed.

Concurrent workloads briefly pushed sampled host CPU usage above 90%, reaching 100%. The runs were throttled with process affinity and reduced priority. No sampled RAM use exceeded 85%. No GPU capture, human playtest or independent review of this new head was run.
