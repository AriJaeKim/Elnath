# Interaction reach overflow and board list limits

- Date: 2027-01-02 JST
- Tested commit: 66d06a788fe5d501338bc815c30d66b259c7fd82
- Base: `main` at 81a63d5fbb117dbbcd7dc0e59e7d8d07a22059dc
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

- `Simulation::check_distance` sums squared axis distances in `u128`. The old `i64` sum overflowed on extreme coordinates.
- `open_walk` samples and the `HomePaths` cell lookup widen both coordinates before subtracting. `HomePaths::next` also drops nodes off the lattice before computing their position, which would otherwise overflow `i32` for a far creature.
- Six `RegionBoard` lists are capped while decoding: wildlife 8, notices 16, plots 4, plot owners 4, duel offers 16, active duels 16.

## Commands

The commands ran on the working tree that was then committed unchanged as the tested commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib -- simulation:: --test-threads=2` | 90 | 0 | 1 ignored, 275 filtered out |
| `cargo test --locked -p elnath_net --lib -- --test-threads=2` | 188 | 0 | 3 ignored |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |

Six of the simulation tests are new. Two cover the coordinate limits. Four, one per view, accept a full list and refuse one entry more, in both postcard and JSON.

## Limitations

- The postcard checks use the crate's test-only codec, not a hostile server over a socket.
- `Footprint::blocks` in `obstacle.rs` still subtracts `i32` coordinates before widening, so `open_walk` as a whole is not proven over the full `i32` range. Saved creature positions are limited to 0 to 1,000,000 mm.
- The new tests were not run against the old code.
- `elnath_sim` and `elnath_net` integration tests (including the pinned wire bytes in `net_perf`), `elnath_client`, a GPU run and a human playtest were not run.
