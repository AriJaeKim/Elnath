# Lamp glow shaped around the ironwork, with a rain shaft

- Date: 2026-12-28 JST
- Tested commit: dee96c5a0607a04893951e3f5ca1fe49ce87253e
- Base: main at 5dad7d1976338dc015f9216a77a65789d111143f
- Host: DESKTOP-5PR6M9A, Windows 11, Intel i7-11370H, debug build, one Cargo job, no GPU run

## What changed

`cone.rs` and `cone.wesl` keep the closed-form integral and multiply it by one weight per ray.

| Property | Before | After |
|---|---|---|
| Core radius | 0.18 m | 0.16 m, scaled to the same peak |
| Outer edge | squared window | cubed window |
| Above the flame | 1.0 | fades to 0.45 by 0.30 m |
| Below the glass in rain | 1.0 | up to 1.0 extra on the shaft axis, starting 0.22 m below the flame |

The volume stays at 1.1 m, so the shaft ends there. The uniform stays at 48 bytes.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- cone --test-threads=1` | 23 | 0 | 0 ignored, 1098 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client -- atmosphere --test-threads=1` | 30 | 0 | 0 ignored, 1091 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass, exit 0 | 0 | 0 |

Two earlier, unpushed versions of the commit failed. In one, a new atmosphere test assumed a single lamp in a test app that has three; it now checks all three. In the other, Clippy rejected an assertion on constants, now a `const` block. The table is from the corrected commit.

## Measurements

The CPU evaluator, seen level from 4 m on a 1 cm grid, against the former formula:

| Measure | Dry | Full rain |
|---|---|---|
| Peak through the flame | within 0.1% | within 0.1% |
| Area above 40% of peak | -35.8% | -35.4% |
| Area above 50% of peak | -35.4% | -35.4% |
| Area above 60% of peak | -33.9% | -33.9% |
| Light in the 0.23 to 0.35 m ironwork ring | -29.7% | not measured |

- Performance: the evaluator and the settled `glow` system make 0 heap allocations. The shader adds arithmetic only: no loop, texture read, pass or draw. GPU time was not measured.

## Callers checked

- `atmosphere::glow` drives the rain value for plaza and standalone lamps. The test steps rain from 0 to 1 and the shaft weight rises on every lamp.
- F9 Low (`Effects::NONE`) still hides and parks the cones, by the existing `settled_hours_light_late_street_lanterns_and_park_hidden_cones`.
- Occlusion: a wall in front gives exactly 0. Views from inside the volume and surfaces at the near plane stay finite, and a farther surface never dims the glow.
- CPU and shader: the test compares the constants by value and the clipping and shape formulas as source text.
- `gleam.wgsl` and `exposure.rs` are unchanged, so the 7.5 cap, wall suppression, 0.55 m recess allowance and warm pool are too. No simulation or replay code changed.

## Limitations

- GPU visual capture is pending the RTX 2080 Ti rollup pass. No person has looked at the result.
- `cone.wesl` was checked by the static audit and source tests. No GPU driver compiled it here.
- The lamp dimensions are those of the plaza and forge lamps. Other lanterns share the same glow shape.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` were outside this slice and need the rollup's update.
