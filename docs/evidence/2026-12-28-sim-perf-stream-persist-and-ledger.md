# Stream Atlas residents into Schema 1 saves

- Date: 2026-12-28 JST
- Tested commit: `e7d65e741cf2925644d996ab95711d2d7ed2f43c`
- Base: `origin/main` at `afea0127688a46535333d012590c750f0983562b`
- Host: Windows 11 Pro, AMD Ryzen 7 7800X3D, Rust 1.100.1, unoptimized test profile, debug info disabled

## Commands

All Cargo invocations used this PowerShell environment. Each started below the RAM and CPU limits, with a stop above 90% RAM.

```powershell
$env:CARGO_BUILD_JOBS='1'; $env:CARGO_INCREMENTAL='0'; $env:RUSTC_WRAPPER=''; $env:CARGO_PROFILE_DEV_DEBUG='0'; $env:CARGO_PROFILE_TEST_DEBUG='0'; $env:RUST_TEST_THREADS='1'
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim --all-targets` | 528 | 0 | 20 ignored by default, including opt-in profiles and long sweeps |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | both pass (exit 0) | 0 | 0 |

## Callers checked

`Atlas::save`, `Atlas::digest_with_stats` on a miss and `Atlas::region_deltas_json` reach `Simulation::encoded_delta`. Serde now writes the exact number of residents, in order, reading each cached routine beside live skills and body. A count mismatch returns an error instead of truncating the sequence. An empty population encodes as `[]`. The typed reference path, cache invalidation, schema, replay inputs and dependencies are unchanged.

Cargo reported 35 targets including the benchmark example, with 0 measured and 0 filtered out. The four existing `atlas_codec` cases each visit four regions and leave two occupied. They check the unchanged length and four digest pins per seed, compare the live digest with the uncached typed snapshot, restore and advance both worlds, and compare delta arrays and save bytes. The suite also exercises generated-world replay and terminal → journal → terminal handoff.

## Byte parity

Before committing, ran `cargo test -p elnath_sim --test atlas_codec -- --nocapture` on both encoders with the same temporary instrumentation in `check_world`. Each run passed 4, failed 0 and ignored 1 release profile. Captures stayed outside the repository. Compared each pair directly with Python `Path.read_bytes()` equality. All 20 pairs matched. The SHA-256 column hashes each seed's five byte strings concatenated in this order — initial Atlas save, next-tick save, initial region array, next-tick region array, next-tick home checkpoint. The BLAKE3 column is the canonical digest stored inside the initial save. Both Atlas saves used schema 1.

| Seed | Initial bytes | Canonical BLAKE3, both runs | SHA-256 of five captures, both runs |
|---:|---:|---|---|
| 0 | 40,128 | `0147cf74a710eee35c92c1c77e3fca70f74e74994014374bdc63657725665a30` | `1b945ee4bb37d3b6af15af9bcf36bc6ec1812579839e4812a42e1e00b4cf53d9` |
| 8 | 34,819 | `a46e73fbbc6ae503491615795582fb930a3b9ae68af1445b3b204f848b18f4bd` | `e29812aca528bb8e2881b27e3079a3d3bcac43dd35e9f7f6b9dd254af83c6a8b` |
| 42 | 35,340 | `d989655f0361c3583bfe4e81774de9a0c2c76977bce5cca1251da284bcd7c2aa` | `993a3b08166cb1236d92930d8bebdb1621bc1b59abb9229d322f5739ea0bc175` |
| 99 | 23,610 | `0d935917de77359e3b897cbe7446745e1b60c4280cdb07e7b3d5a71581b63be5` | `489d2e0e078c27655e52b68dda469cc537d81c24ec536b33bfe3c7fc63e34990` |

## Heap requests and CPU timing

The existing thread-local counter counts allocations and reallocations. Each operation saved 4–6 requests across two nonempty active regions, including vector growth. Removing the two staging vectors saves at least one allocation per active region. The cached digest still makes one 64-byte request on every fixture. The regression limits the post-tick save to 4 calls, the digest miss to 9 and the region array to 10.

| Seed | Post-tick save | Digest miss | Region array | Requested bytes saved per operation |
|---:|---:|---:|---:|---:|
| 0 | 8 → 4 | 13 → 9 | 12 → 8 | 1,024 |
| 8 | 10 → 4 | 15 → 9 | 16 → 10 | 1,792 |
| 42 | 8 → 4 | 13 → 9 | 13 → 9 | 1,024 |
| 99 | 8 → 4 | 13 → 9 | 12 → 8 | 1,024 |

For each seed the temporary probe used `profile::Samples` from `tests/support/profile.rs` to time 200 alternating calls to `atlas.save()` and `atlas.region_deltas_json()` after the second step and digest check. No stepping, disk I/O or allocation counting inside those timings. Values are elapsed microseconds on CPU, p50 / p95, before → after. The host was shared. Results varied by seed, with higher median times on three seeds. These runs establish allocation savings only.

| Seed | Warm save (µs) | Region array (µs) |
|---:|---:|---:|
| 0 | 326.0 / 365.3 → 176.7 / 361.7 | 105.5 / 115.1 → 56.2 / 114.8 |
| 8 | 354.5 / 373.6 → 366.6 / 390.4 | 135.8 / 145.7 → 137.5 / 148.1 |
| 42 | 312.7 / 385.9 → 381.9 / 402.4 | 125.3 / 154.2 → 150.5 / 159.9 |
| 99 | 309.0 / 327.6 → 330.7 / 342.0 | 102.8 / 109.4 → 107.6 / 113.9 |

## Limitations

- Finding #9 only. Finding #10 belongs to the separate network slice at `crates/elnath_net/src/server.rs:637`. No server edits, Protocol 13 measurements or ledger allocation claims here.
- The terminal uses a separate expedition journal. Desktop and network binaries, solo/server exchange, GPU checks and human playtesting were outside this simulation-only run.
- Index refresh, architecture-map verification and independent blind review are deferred to rollup.
