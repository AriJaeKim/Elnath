# Minimum-change resource reachability repair

Tested code commit `b1aa6a2be08d2db7cdd0a99022afc12e2f9224ea` on
`3fc4fe9caf860a3084e08d0863effd6324f9ab01`, 2026-12-26 JST.
Windows, Rust 1.100.1, CPU only, debug tests.

## Opt-in boundary

Use `elnath_worldgen::generate_reachable` or the cached
`RegionGenerator::generate_reachable` for new worlds that need the guarantee.
Both return the original bundle when the actor can already reach interior
reed, clay and ore. A repair changes the region digest. Use the same generator
when restoring a world.

The existing `generate`, `generate_constrained`, their cached equivalents and
the client, server and sweep callers retain the original behavior. The home
region of seed `5625365687987180108` is both a missing-ore case and entry
`SPREAD.wrapping_mul(28)` in the pinned 64-home sweep. Its original actor
component had 270 interior reed samples, 420 clay and no ore. Changing the
default would invalidate the pin. Switching callers is deferred to a
versioned rollout.

## Behavior verified

- Compared 576 cached legacy and opt-in bundles over 64 seeds and nine
  coordinates each. All 563 complete regions had identical bundles and
  digests. The changed set matched all 13 original counterexamples exactly.
- Each of the 13 changed one interior biome sample in the actor's four-way
  component. Undoing that edit reproduced the entire original region,
  including all borders, scatter, buildings, heights and water. Navigation
  cells and component labels matched. Uncached regeneration repeated each
  repaired bundle and digest.
- In all 13, the actor followed baked paths using `Move` from the actual
  simulation spawn and completed `Gather` for reed, clay and ore. Inventory
  checks confirmed 39 of 39 expected items.
- The eight-state assignment minimizes changed samples, then total weight
  transferred, then total elevation distance in millimetres, then row-major
  edit indices. Reeds favor the lowest reachable interior ground, clay the
  midpoint and ore the highest. Heights never change.
- Synthetic tests cover competing assignments, the only existing clay site,
  rock and snow, elevation and index ties, flooded spawn, disconnected
  islands and border exclusion. One or two interior sites return an explicit
  error. Fully flooded terrain reports no walkable actor spawn.

## Checks

Cargo used an empty `RUSTC_WRAPPER`, two build jobs, zero dev and test debug
info, one test thread and two Rayon threads.

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_worldgen` | 75 passed, 0 failed, 3 timing profiles ignored. All 4 zero-drift tests passed with unchanged pins. |
| `cargo test --locked -j 2 -p elnath_sim --test worldgen_invariants` | 4 passed, 0 failed, 1 ignored comparison run separately below. |
| `cargo test --locked -j 2 -p elnath_sim --test worldgen_invariants reachable_generation_changes_only_the_thirteen_missing_ore_regions -- --ignored --exact` | 1 passed, 0 failed, 4 filtered out. |
| `cargo clippy --locked -j 2 -p elnath_worldgen -p elnath_sim --all-targets -- -D warnings` | Passed, 0 warnings. |
| `cargo fmt --all -- --check` and `git diff --check` | Passed, 0 findings. |
| `python -I -B tools/audit_privacy.py` | Passed, 0 findings. |
| `python -I -B tools/generate_architecture_map.py --check` | Failed with stale source, API and test entries. Index updates are reserved for rollup #148. |

No GPU, human playtest, network test or migration of existing saves ran.
