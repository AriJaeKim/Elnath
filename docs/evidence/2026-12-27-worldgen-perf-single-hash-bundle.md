# Hash freshly generated horizon regions once

- Date: 2026-12-27 JST
- Tested commit: `a2f36da7b08368e211a252bcf29b5669b0dca9bf`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Pro, CPU only, unoptimized test profile, debug info off

## Commands

Every Cargo invocation used these PowerShell settings, including the metadata query in the provenance audit.

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:RUSTC_WRAPPER=''
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:RUST_TEST_THREADS='1'
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_core -p elnath_worldgen --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_core -p elnath_worldgen --all-targets` | 197 (113 core, 84 worldgen) | 0 | 4 ignored opt-in wall-clock profiles |
| `cargo test -p elnath_worldgen --test horizon_hashes -- --nocapture` | 1 per run, 5 runs | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | — | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | — | — |
| `git diff --check` and `git diff --check origin/main HEAD` | pass (exit 0 each) | — | — |

## Hash counts and timing

Seed 42, coordinates −2 through 2 on both axes excluding (0, 0), two workers, four in flight and a fresh corner cache per path. The dedicated integration test records completed region digests by ID through the core `test-region-hashes` dev-dependency feature. It checks every neighbour independently. Each run measures the original closure first, then the owned-region path, from first request through final drain. Times include generation, queueing and 1 ms polling sleeps. Final sorting, digest comparison and JSON comparison follow the timer.

| Worker path | Hashes per ID | Total hashes | Five runs (ms) | Median (ms) |
|---|---:|---:|---|---:|
| `Prefetcher::new` with `RegionGenerator::generate` | 2 | 48 | 429.6221, 421.8229, 442.3742, 442.4964, 429.9371 | 429.9371 |
| `Prefetcher::for_horizon` | 1 | 24 | 409.0499, 387.4153, 388.1564, 395.1629, 384.7252 | 388.1564 |

The hash count change (48 -> 24) avoids a second serialization of 24 × 3 × 65 × 65 = 304,200 raster entries plus scatter and settlement data. Wall times are local samples under shared load. There is no timing threshold.

On the base with only the hash hook and baseline test added, the original worker measured 48 hashes in 418.4745 ms with the focused command above. The BLAKE3 of the compact JSON array of 24 complete bundles sorted by region ID was `83e8fb4b4df5c639e57baf0b18eecc06f94be48532b97366372bdcf24938cdc5`. The regression pins that value, compares all digest strings and compares every serialized bundle byte for byte. All four zero-drift tests passed. The Git blob of `crates/elnath_worldgen/tests/zero_drift.rs` is `446b76bc5da31525547e1ef13ca987f7ad9ad8f5` on both revisions.

## Callers checked

- `Prefetcher::for_horizon` generates a raw region and passes ownership to `VerifiedBundle::from_owned`. The integration test exercises the worker queue and drains immutable results.
- `Prefetcher::new` still checks the requested ID and uses `VerifiedBundle::new` to recompute the supplied bundle digest. Tests cover wrong IDs, stale terrain, damaged digest strings, exact error messages and worker recovery. Both constructors reject the same eight malformed structures.

## Limitations

The desktop caller in `crates/elnath_client/src/horizon.rs:133-136` still uses `Prefetcher::new`. Switching it to `Prefetcher::for_horizon(workers, MAX_IN_FLIGHT)` is deferred to the next client rollup PR. This is a headless library result and does not qualify as Live & Wired. Counts end at worker drain and exclude downstream LOD verification. This slice ran no client, simulation or network builds, GPU checks or human playtests. Index refresh and blind review are deferred to rollup.
