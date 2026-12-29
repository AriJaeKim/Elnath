# Wildlife refuge selector rejects narrow water troughs

- Date: 2026-12-29 JST
- Tested commit: 553760bbaa3889e35090446c347989de979a4a09
- Base: origin/main at 12ac981459481b65319095be66012167e9332379
- Host: Windows 11 x86_64 CPU workstation (Intel Core i7-11370H), debug build, no GPU used

`compute_spawn_table` now checks the path from home to refuge with `open_walk`, which samples at most 250 mm apart. The former check sampled five interior points and could step over a 400 mm trough. `segment_clear_for_wildlife` and `REFUGE_PATH_SAMPLES` are removed.

## Commands

Environment: `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=` (empty), `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim -p elnath_net <target> -- --test-threads=1`, once per target (see below) | 850 | 0 | 33 ignored: 8 need a live PostgreSQL, 25 are opt-in profiles or long sweeps |
| `cargo test --locked -p elnath_sim -p elnath_net --lib creatures_get_home_from_wherever -- --ignored --test-threads=1` | 1 | 0 | 0 (one of the 33 above, run separately) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The suite was built once with `--no-run`. Then `<target>` was `--lib`, `--bins`, `--doc` and `--test <name>` for every integration test, four processes at a time. `net_perf`, `sim_perf`, `wan_load_stress` and `economy_stress` ran alone. The single command covering all targets was not run.

## Results

| 48-case trough matrix | Before | After |
|---|---|---|
| `PreferredClear` / `Fallback` | 32 / 16 | 12 / 36 |
| Clear although water lies between | 20 | 0 |
| Refused although dry | 0 | 0 |

- All 12 `PreferredClear` walks arrive with 0 water entries, 0 stalls and 0 reversals. No walk in the matrix touches water.
- `pasture_ledge_narrow_trough_is_not_a_preferred_refuge` pins the 400 mm trough (`dip_mm = 100`) as `Fallback` both ways.
- Of 128 homes generated beside a trough, none gets a refuge across it.
- Five digests in `simulation/tests/spawn_cache.rs` changed: both for 5 regions, the spawn digest for 20, and both for 64. That map has no water or buildings, so the finer check is rejecting paths that clip the sanctuary. The other three digests are unchanged.

## Callers checked

- `spawn_table` is the only caller of `compute_spawn_table` outside tests. It serves `wilds::tick`, `wilds_pack` and `wilds_creatures`, exercised by `tests/wilds.rs` (12 tests) and `spawn_cache`.
- `OnceLock` caching is unchanged. `spawn_cache` asserts one build per region and none on warm ticks or queries. `open_walk` does not allocate and is unchanged.
- `homeward` and `HomePaths` already used `open_walk`. The ignored sweep walks creatures home from the new refuges on 12 seeds.

## Limitations

- **Living-world session journals.** A temporary probe, not committed, compared both selectors: 63 of 1,944 homes, in 55 of 243 generated regions, get a different refuge. `Session::load_verified` replays a journal and compares digests. A journal recorded with living enabled by an older build, in which one of those creatures fled, can therefore be refused with "Session digest mismatch". This follows from the code; no such journal was tested. Checkpoints store positions, not refuges, so they are not replayed; a creature fleeing when saved may head for a different refuge.
- **Water narrower than about 250 mm.** It can still fall between two samples and be called clear. The 210 mm troughs in the matrix (`dip_mm = 50`) are caught at the tested positions only. The stepper still refuses to enter water.
- A `Fallback` refuge can still lie across water when no clear one exists. The creature then stops short of it.
- Building the spawn table took about 2.8 times as long in the probe (debug build, about 49 to 139 ms per region). It is built once per loaded region, on the first living tick or query. Release timing was not measured.
- `docs/FEATURE_CATALOG.md` and `docs/SYSTEMS.md` still describe the 20 misses and an unchanged selector. They are outside this slice and need updating in the rollup.
- No GPU run and no human playtest.
