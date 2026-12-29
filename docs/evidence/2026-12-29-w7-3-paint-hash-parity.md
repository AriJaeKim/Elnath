# W7-3: CPU wash hash matches the shader's operation order

- Tested commit: fc339e4495318d256fbecbf79b7e8f8ba53fe30b
- Base: origin/main at 12ac981459481b65319095be66012167e9332379
- Host: Windows 11 x86_64 workstation, PowerShell 5.1

## Change

- `tests::wash::hash` in `crates/elnath_client/src/paint.rs` now computes `[a + d, b + d, c + d]`, then `(qx + qy) * qz`, as `hash` in `world.wgsl` does. It previously computed `(a + b + 2. * d) * (c + d)`, which can round differently in f32.
- `pasture_stipple_matches_the_shader` now also asserts `return fract((q.x + q.y) * q.z);` in `world.wgsl`. No tolerance changed.
- `docs/ARCHITECTURE_MAP.md` was regenerated. Only line counts and line numbers for `paint.rs` changed.

## Commands and results

Environment: `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=""`, `RUST_TEST_THREADS=1`.

The Cargo commands ran on the working tree whose `paint.rs` was then committed unchanged as the tested commit.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | exit 0 |
| `cargo test --locked -p elnath_client --lib paint -- --test-threads=1` | exit 101, `no library targets found in package elnath_client`; no tests ran |
| `cargo test --locked -p elnath_client --bins paint -- --test-threads=1 --nocapture` | exit 0; 16 passed, 0 failed, 0 ignored, 1278 filtered out |
| `python -I -B tools/generate_architecture_map.py` then `--check` | exit 0; map current |
| `python -I -B tools/audit_provenance.py` | exit 0; `status: pass`, 898 crates, 60 assets, 0 errors |
| `git diff --check origin/main..HEAD` (at the tested commit) | exit 0 |

`--bins` replaces the requested `--lib` run because `paint` is a module of the binary (`main.rs`). The 16 tests include the `paint` tests and others whose names match the filter. `pasture_stipple_matches_the_shader`, `pasture_stipple_steadies_square_pixels` and `pasture_stipple_steadies_oblique_pixels` passed; the two stipple checks cover `wash` and `gold_cover` at the existing tolerances.

## Callers checked

`hash` is local to the test helper `wash`. `wash` is used by `fleck`, which is used by `gold_cover`, `gold_reference` and `stipple`, reached from the two stipple tests. All are inside `paint.rs`'s test module, so no shipped code path changes.

## Limitations

- The shader test compares source text. It does not run the WGSL or compare CPU and GPU values bit for bit.
- A GPU compiler may still fuse or reorder float operations.
- Stipple error figures were not captured before the change, so no before/after comparison is claimed.
- The full `elnath_client` and workspace test suites were not run. No GPU run or human playtest was done.
