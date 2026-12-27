# Wildlife spawn tables in occupied regions

The four-slot FIFO rebuilt every table on every tick with five or more occupied regions in this benchmark. Each loaded simulation now owns one lazy `OnceLock<SpawnTable>` alongside its home paths. The tick, `wilds_pack` and `wilds_creatures` borrow that table. Unloading drops it. A restored simulation starts cold. Neither the region checkpoint nor the Schema 1 Atlas save includes the cache.

## Measurements

Base `a3c699892059f8d1a618b045c48b0a0029797896` and code `6796b6466c70423e327e09734d339e98da7580eb`. One unoptimized test run per version on Windows x86-64 with Rust 1.100.1. Times cover 60 warm `Atlas::step(&[])` calls, excluding setup, the first step, queries and hashing.

| Active regions | First step, both | Warm builds before | Warm builds after | Query builds before | Query builds after | Before (ms) | After (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 4 | 0 | 0 | 0 | 0 | 16.89 | 22.88 |
| 5 | 5 | 300 | 0 | 5 | 0 | 2,823.72 | 87.59 |
| 20 | 20 | 1,200 | 0 | 20 | 0 | 7,534.23 | 363.37 |
| 64 | 64 | 3,840 | 0 | 64 | 0 | 25,893.09 | 1,269.91 |

The four-region run was slower in this sample. Host load varied, so the tests assert counts and digests only. These timings describe a synthetic workload and do not establish a production tick budget.

## Fixture and parity

[The test](../../crates/elnath_sim/src/simulation/tests/spawn_cache.rs) restores a tick-zero Atlas on flat 24 m regions with one actor outside sanctuary in each. The seed equals the region count. The test counts calls inside `compute_spawn_table` on the stepping thread. It checks that every cache is populated after the first step and reads both wildlife views once per region after tick 61.

The FIFO baseline used the same fixture and test-only counter before adding the cache assertions and digest pins. All four Atlas digests and all four ordered creature digests matched the baseline. The latter cover ID, species, home, refuge and grounded position, including calm spawns absent from save deltas. A second test covers the disabled revision, query-first initialization, byte-identical checkpoints across queries and subsequent tick reuse.

## Verification

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:RUSTC_WRAPPER=''
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:RUST_TEST_THREADS='1'
```

| Command | Result |
| --- | --- |
| `cargo test -p elnath_sim --lib occupied_regions_reuse_spawns_and_replay_identically -- --nocapture` | Instrumented baseline, 1 passed, 0 failed, 0 ignored, 252 filtered |
| `cargo test -p elnath_sim --lib simulation::tests::spawn_cache -- --nocapture` | Code tree, 2 passed, 0 failed, 0 ignored, 252 filtered |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | PASS |
| `cargo test -p elnath_sim` | 520 passed, 0 failed, 20 ignored, 0 filtered across 35 test summaries |
| `python -I -B tools/audit_provenance.py` | PASS, 60 assets and 898 crates |
| `python -I -B tools/audit_privacy.py` | PASS, 0 findings |
| `git diff --check` and `git diff --check a3c699892059f8d1a618b045c48b0a0029797896 HEAD` | PASS |

The 20 ignored tests include the opt-in wildlife return-path sweep, long replay and seed sweeps, and profiling runs. They were not run separately. The full test log's SHA-256 was `1f7da79b2472bb7868dc5e26b661086627a9d75e8a2b6e78b8e392f7d064657a`.

An initial baseline fixture used ground elevation in place of the actor's actual spawn height and failed the sanctuary check. The measured runs use the corrected actor height. Index refresh and independent blind review are deferred to the rollup.
