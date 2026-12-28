# Victorian facade rooflines, shopfronts and ironwork

- Date: 2026-12-28 JST
- Tested commit: `2980d1b370207b0f81cb8596cacfec9c457e3bc0`
- Base: `origin/main` at `5dad7d1976338dc015f9216a77a65789d111143f`
- Host: Windows 11, unoptimized dev and test profiles, CPU only

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -p elnath_client --bin elnath_client -- facade --test-threads=1` | 19 | 0 | 0 ignored, 1101 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client -- street --test-threads=1` | 14 | 0 | 0 ignored, 1106 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets (exit 0) | 0 errors | — |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | — | — |

One test matches both filters, so the two runs cover 32 distinct tests. Five are new. Cargo ran with `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, no compiler wrapper and debug info off. RAM was 56.3% and CPU 16% at the start.

## What changed

`Profile::of` picks one of three profiles from the lot ID. The 453 generated test houses split into 136 `Stacks`, 172 `Parapet` and 145 `Returns`.

| Profile | Roofline | Oriel and pediment |
|---|---|---|
| `Stacks` | Chimneys with three pots, two on cottages and one beside the forge flue | Iron cresting and crossed wall ties |
| `Parapet` | Stone-capped steps on both gable ends | Stepped stone tablets |
| `Returns` | Raking stone coping, corner urns and deep cornice returns | Projecting stone tiers and roundels |

Every house also gets sign boards and panelled risers centred on the street windows, two rear downpipes and iron ridge cresting.

## Triangles and batches

Ranges cover all 453 houses. Base figures come from the same test on the unmodified base.

| Kind | Near, base | Near, tested | Far, base | Far, tested | Batches near / far |
|---|---:|---:|---:|---:|---:|
| Forge | 9496–9640 | 10424–10816 | 2864–3008 | 3188–3632 | 7 / 6, unchanged |
| Cottage | 6120–9376 | 7168–10552 | 1752–2792 | 2280–3416 | 6 / 5, unchanged |

One sample house of each kind, near / far triangles:

| House | `Stacks` | `Parapet` | `Returns` |
|---|---:|---:|---:|
| Forge | 10568 / 3332 | 10724 / 3536 | 10816 / 3632 |
| Two-storey cottage | 10532 / 3344 | 10460 / 3320 | 10552 / 3416 |
| Low cottage | 7168 / 2304 | 7168 / 2280 | 7272 / 2376 |

The tightest margin is 1184 triangles under the 12,000 near limit. The far mesh stays below half of the near mesh in every case. These detailed counts were printed by `--nocapture` runs before the commit. Only test code changed after them. The committed tests recheck the limits.

## Callers checked

- `scenery::spawn` draws the batches from `Facade::build`. Its glass and room tag test passes. Batches per house match the base, so the slice adds no facade entities.
- `street::dress` budgets houses and props together. The largest town uses 120 of 120 entities. A new test gives every house in each 16-lot town each profile in turn. Props do not move, the total stays at or below 120 and at most 8 street lights are lit.
- `RoofFootprint::from_building` gives the same shelter bounds for all three profiles. `atmosphere.rs` is unchanged.
- Wall, door, step, porch hood, porch lamp, roof and gable vertices are identical between profiles with the same oriel side. Wall bounds still equal the collider. The camera reads the house footprint only.
- The three skylines differ by more than 0.2 m on at least 24 of 121 sample lines, near and far.
- Plinths and steps start below grade. Downpipe feet sit inside the lower plinth course. Every part's bounding box joins a chain of touching boxes down to the ground.
- A full banner swing still clears the side walls by 0.130 m.

## Performance and limitations

- Meshes are built once per region load. There is no per-frame work, new dependency, simulation change or save change.
- The clay GPU capture is pending the RTX 2080 Ti rollup pass. No GPU frame timing, image comparison or human playtest was run, so the look is unreviewed.
- The floating-part test uses bounding boxes. It can miss a small gap beside a sloped or rotated piece.
- `detail.rs` did not need a change. The F9 Low tests were not in the two filters and were not run.
- The feature catalog, systems list and backlog are left for the rollup, as the slice brief requires.
- No independent review has been done.
