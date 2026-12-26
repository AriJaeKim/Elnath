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
