# H0 · Rules and offline inspection

The parent was `a3c699892059f8d1a618b045c48b0a0029797896`. Checks below ran on code commit `fb747e5dca251140c473323b647667e19b913ff2`. The index refresh and independent blind review are deferred to the rollup. No desktop or GPU playtest was run.

## Work removed

| Fixture | Parent | H0 |
| --- | ---: | ---: |
| Full rules traversals, 128 × 4 valid scrolls, warm | 1,024 | 0 |
| Full rules traversals, equal mutable registry | 1,024 | 1,024 |
| Region verification hashes, residents and 0 pages | 4 | 2 |
| Same, 3 pages | 7 | 2 |
| Same, 32 pages | 36 | 2 |

**Rules, 1,024 -> 0.** A thread-local counter in the canonical hash counts both the digest check and recompilation for each scroll. The equal clone exercises the uncached path. Eight concurrent cold callers produced one initialization in the isolated test. The built-in digest remains `7e2e222bddd6641860fcb1d0a06aa71416dde8853ddffdf1837fc8f50d633534`. The tests cover its prefix, deserialization, mutation after hashing, stale stamps, wrong rules and tampered scrolls.

**Inspection, 36 -> 2.** The original path verifies two simulations, two resident nav bakes and each first-pass page. Each independent execution now checks coordinates, constructs one verified bundle and shares it with simulation, navigation and hierarchy reads. Public page reads still verify the supplied world. The regression measures the difference indirectly. It matches ownership allocations, calibrates heap requests and bytes against one real `WorldBundle::verify()`, and checks that exactly 2, 5 and 34 such costs disappear. It also counts two source calls and compares every page and both final digests. Tests reject corruption or wrong coordinates on either pass, valid replay divergence, mismatched pages and changed checkpoint data. The gather fixture compares save bytes at ticks 0, 60 and 180.

## Output parity

Seed 42, 32 ticks, no steps and the first N hierarchy ticks starting at zero. The built-in plan uses 180 ticks and two gather holds. Parent and candidate stdout matched byte for byte including the final newline.

| Plan | Bytes | SHA-256 of stdout |
| --- | ---: | --- |
| 0 | 193 | `307e122ce84f0e8a5208cf654f10fd827153cae74d6fb771f6e7d902fc21bc93` |
| 3 | 22,293 | `c493d31d87c2bf38413816ccb018d1a902543a642e4d684d888831f63f6d6323` |
| 32 | 235,958 | `6a461e040e292b9973366c095952a59b138fdadf9b7184d64f1cdb3a412a8e53` |
| Built-in | 33,117 | `50ab01da9f288e8e73ea79fb297bdeead83209af999a4c35b7f1562b8cc5da0d` |

## Timing samples

Unoptimized wall-clock means on a shared host. The CLI samples include process startup, two independent generations and a stdout comparison after a warm-up. The belt sample uses 128 `TechniqueBelt` instances with zero or four `signature_bladesmith_crescent` scrolls each. A local probe ran `valid_with_rules(128, 4, registry)` over all belts once to warm up, then 20 times.

| Case | Parent | H0 |
| --- | ---: | ---: |
| Empty belts | 8.69 µs | 9.36 µs |
| Full belts | 20.60 ms | 2.52 ms |
| CLI 0 pages, 3 runs | 636.26 ms | 625.11 ms |
| CLI 3 pages, 3 runs | 691.74 ms | 583.32 ms |
| CLI 32 pages, 3 runs | 820.66 ms | 628.59 ms |
| CLI built-in, 3 runs | 1,073.63 ms | 1,197.77 ms |

Empty belts avoid no hashes. The built-in plan was slower in this sample. These short runs under varying host load do not establish a general latency improvement.

## Verification

The CLI is a binary of `elnath_net` and the playtest runs in `elnath_sim`. Cargo ran with `CARGO_BUILD_JOBS=1`, `RUSTC_WRAPPER` empty, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`.

```text
cargo fmt --all -- --check
cargo clippy -p elnath_core -p elnath_sim -p elnath_net --all-targets -- -D warnings
cargo test -p elnath_core -p elnath_sim -p elnath_net --all-targets
python -I -B tools/audit_provenance.py
python -I -B tools/audit_privacy.py
git diff --check
git diff --check a3c699892059f8d1a618b045c48b0a0029797896 HEAD
```

All 68 test targets completed with **890 passed, 0 failed, 32 ignored** and no filtered tests.

| Package | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| `elnath_core` | 115 | 0 | 0 |
| `elnath_sim` | 521 | 0 | 20 |
| `elnath_net` | 254 | 0 | 12 |

Test stdout SHA-256 was `5ec171e342a9e70e7fb9667c1bf5a1cee187cc23244d548268f591b765b305c1`.

Additional checks during development used the following commands. The isolated cold test and focused tests are excluded from the all-targets totals. The parent CLI was built from the pinned parent. The candidate CLI came from the test build.

```text
cargo build -p elnath_net --bin elnath_cli
cargo test -p elnath_core --lib registry::tests::concurrent_builtin_digest_matches_canonical -- --exact --nocapture
cargo test -p elnath_core --lib warm_scroll_validation
cargo test -p elnath_sim -p elnath_net --lib inspect::tests:: -- --nocapture
cargo test -p elnath_sim -p elnath_net --test inspection --test inspect_cli
target/debug/elnath_cli --inspect-builtin
target/debug/elnath_cli --inspect-playtest target/debug/h0-plan-0.json
target/debug/elnath_cli --inspect-playtest target/debug/h0-plan-3.json
target/debug/elnath_cli --inspect-playtest target/debug/h0-plan-32.json
```

Provenance passed for 60 assets and 898 crates. Privacy reported zero findings. Formatting, Clippy and both diff checks passed.
