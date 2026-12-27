# Settlement apron grading and save compatibility

- Date: 2026-12-27 JST
- Tested commit: `801986bfb27a8bf98766d931aa80954f10c141d7`
- Base: `origin/feat/worldgen-p1-settlement-apron-grading` at `955e6b9bbcbb4384ffa942c6cee6a0871a163fd0`
- Legacy reference: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Home, Intel Core i7-11370H, CPU only, unoptimized dev and test profiles
- Environment: `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1`. Cargo ran sequentially with admission limits of 85% RAM and 90% CPU.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_worldgen --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_worldgen --all-targets` | 84 | 0 | 4 opt-in release timing profiles |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check`, `git diff --check HEAD^ HEAD`, `git diff --check origin/main...HEAD` | all pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale map | Refresh deferred to rollup |

The 84 passes comprise 31 library, 2 binary, 12 biome constraints, 5 distant summary, 8 navigation, 11 navigation bake, 5 prefetch, 6 region and 4 zero-drift tests. The ignored profiles cover biome constraints, navigation, generation and reachable generation.

## Callers checked

Direct and cached `generate` keep the original smooth grade, even when it isolates a settlement. Distant terrain uses the same grade. Both `generate_reachable` callers still start with legacy terrain and can repair resources. Save restoration compares the stored region hash to the regenerated bundle in `crates/elnath_sim/src/simulation/persist.rs`.

Only direct and cached `generate_constrained` opt in to checking that the settlement center keeps a dry route to a border. Before placing buildings, the check uses the navigation bake's rounded heights, slope flags and cardinal neighbors. A disconnected smooth grade triggers a retry that clamps the original heights to a band widening by 1,000 mm per ring from the plateau. If the retry also fails, the site is dropped and the input terrain is unchanged. Both entry points return an error if the final landmark report fails. A repair or rejected site can change the digest.

### Synthetic ridge

The 65×65 dry fixture uses Chebyshev distance `r` from [32, 32]. Heights in mm are `14000 - 800r` through radius 5 and `max(7300, 10000 - 450(r - 5))` beyond it. `grading_a_dry_ridge_keeps_the_border_reachable` counts terrain samples without building footprints and separately validates the complete 2×2 settlement.

| Terrain | Maximum cardinal step | Reachable samples from center | Border reached |
|---|---:|---:|---|
| Before grading | 800 mm | 4,225 | Yes |
| Legacy smooth grade | 1,234 mm | 169 | No |
| Opt-in retry | 1,000 mm | 4,225 | Yes |

`legacy_generation_preserves_the_dry_ridge_save_hash` pins the height raster and full region against the legacy reference. For an independent comparison, temporary source copies substituted the ridge only at the elevation input for seed 1 at (0, 0). Direct and cached public calls agreed on each path. The legacy and default navigation digest was `c3e6c5b08c460f28ceb28dbe48c97330815e344a1e916ca6e529c9e047a8e27c`. The region digest includes buildings, biome weights and scatter.

| Ridge generator | BLAKE3 of heights in mm | Region BLAKE3 |
|---|---|---|
| Legacy reference and tested `generate` | `ac898427b2b87263356d78267ef60eb04ca268d7519a24196c7fd75f10ca2e95` | `41b8d1e68c711f417d15785b30541f2767e724f5f95b9981fda5473c0084f43a` |
| Tested `generate_constrained` | `716ab116500db5148f0b918401dd9e799a8616e17a43bead0db2c65d2d15c5a3` | `508d70901971cb44502f0895d187cbc3156629300916f3b762277767165513da` |

The separate 6,700 mm cliff fixture checks rejection without terrain edits and a validation error for a stranded dry spawn. The 64-seed sweep and cached 3×3 grids exercised successful generation. All four `zero_drift` tests passed with unchanged pins. The public-call probe also found identical default and constrained bundles for unmodified home seeds 42 and 5625365687987180108.

## Performance and coding practices

A temporary probe timed only `grade` on identical inputs in the test profile. Each input had 10 warm-up pairs and 101 measured pairs, alternating order and excluding map cloning. Times are wall-clock microseconds on a shared CPU.

| Input | Legacy p50 / p95 (µs) | Opt-in p50 / p95 (µs) |
|---|---:|---:|
| Synthetic ridge | 3,361 / 3,555 | 3,654 / 3,945 |
| Home seed 42 | 2,245 / 2,455 | 2,411 / 2,567 |
| Home seed 5625365687987180108 | 3,284 / 3,675 | 3,538 / 4,036 |

Default generation skips the connectivity search and retry buffers. The opt-in search reuses the height raster and uses bounded stack storage. No new dependency, per-frame work or simulation tick allocation was introduced.

## Limitations

Only synthetic fixtures are shown to trigger the clamp. The 1,000 mm maximum step and 4,225 reachable samples apply to the repaired ridge. Other aprons can retain steeper steps wherever a dry route survives. No exhaustive seed search, save round-trip, full workspace suite, GPU run or human playtest was performed. The four indexes and independent blind review remain for rollup.
