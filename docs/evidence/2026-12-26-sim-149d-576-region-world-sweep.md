# 149-D · World generation across 64 neighbourhoods

- Date: 2026-12-26 JST
- Tested commit: `2dbed4f2e4ffdd5ded3e616a1ad9e9b39a36f59a`
- Base: `origin/main` at `8a398853f44309799afb9c59da61819e1006fef1`
- Host: Windows 11, Intel Core i7-11370H, CPU only, debug and release, Rust 1.100.1

## Results

**563 of 576 regions passed.** The 13 counterexamples span 12 seeds. The
sweep took **37.140 s** of wall time measured inside the test, excluding
compilation, Cargo lock waits and the separate two-day soak.

All 576 regions reproduced the same bundle and digest, passed the terrain,
spawn and navigation checks and had reachable reed and clay. In each case
below, the actor's four-way walkable component contained **no interior ore
sample**. The ignored sweep fails on these counterexamples. There is no
allowlist and the generator is unchanged.

| Seed | x | z |
|---:|---:|---:|
| 242678309088164554 | 1 | 1 |
| 1663341875487337577 | 0 | -1 |
| 4354685564936845354 | 1 | -1 |
| 4990025626462012731 | 0 | 1 |
| 5625365687987180108 | 0 | 0 |
| 5625365687987180108 | 1 | 0 |
| 6896045811037514862 | 1 | -1 |
| 8316709377436687885 | -1 | -1 |
| 10615391314449192839 | -1 | 1 |
| 12036054880848365862 | 1 | 0 |
| 12671394942373533239 | 1 | 1 |
| 13942075065423867993 | 1 | 1 |
| 14334736817860870816 | 1 | 1 |

## Commands

`CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1` and `RAYON_NUM_THREADS=2`
were set for Cargo tests and Clippy.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_sim --test seed_sweep --test worldgen_invariants` | 6 | 0 | 2 ignored release tests |
| `cargo test --locked --release -j 2 -p elnath_sim --test seed_sweep --test worldgen_invariants -- --ignored --nocapture` | 1 (two-day soak, 64/64 homes in 677.728 s) | 1 (576-region sweep, exit 101) | 3 filtered in `seed_sweep`. Cargo stopped before `worldgen_invariants`, which has no ignored tests |
| `cargo fmt --all -- --check` | pass (0) | — | — |
| `cargo clippy --locked -j 2 -p elnath_sim --tests -- -D warnings` | pass (0) | — | — |
| `python -I -B tools/audit_privacy.py` | pass (0) | — | — |
| `python -I -B tools/audit_provenance.py` | pass (0), 898 crates and 58 assets | — | — |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (0) | — | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | fail (1), stale test entries | — |

## Callers checked

The default `flooded_home_and_eight_neighbours_have_reachable_materials`
and ignored `sixty_four_seeds_cover_nine_regions_each` both exercise
`check_neighbour` in `seed_sweep.rs`. They generate every pair of x and z
offsets from −1 through 1. Each region gets two independent `generate` calls.
`Simulation::new` supplies the actor and stall. The test checks bounds, wall
clearance, dry ground, walkability and a connection to the plaza when present.
`NavBake::reachability_report` verifies the bake and checks door and workbench
access. `Simulation::material` identifies gathering sites on the actor's
component, including when flooding moves the spawn away from the midpoint.

The default run also exercised the existing 64 home simulations and their
checkpoints, the flooded Atlas starts, the 72-region ground-plane fixture
and both Atlas replay journeys in `worldgen_invariants.rs`.

## Limitations

- Interior sample connectivity does not prove a movement or gathering action,
  a site within 40 m, border access, or access via a neighbouring region.
  The sweep skips the outer sample ring. Material lookup rounds to the
  nearest sample and clamps to the grid, so an actor inside the boundary
  can still gather from a border sample. Missing interior ore does not
  establish that ore is impossible to gather.
- Runtime performance and GPU budgets are N/A for this test-only change.
  The shared host reached 100% CPU during concurrent builds despite reducing
  process affinity and priority. The elapsed time is diagnostic.
- The architecture map, feature catalog, systems list and backlog refresh
  are deferred to rollup by slice scope. Independent blind review is pending.
- No client, network, GPU or human playtest ran.
