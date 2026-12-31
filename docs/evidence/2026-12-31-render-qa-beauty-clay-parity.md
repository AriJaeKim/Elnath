# Zero-pixel Beauty/Clay geometry parity evaluator

- Date: 2026-12-31 JST
- Tested commit: 8cde7342587c11a4db76eb9c4add70c25cfa276b
- Base: main at 0f08f917e51758f68cf0b5d2c933eb9341c9e90a
- Host: Windows 11 desktop, CPU only, debug build

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. The test commands also ran with `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`, because the disk was nearly full. The test runs were made on the working tree that was then committed unchanged.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --bin elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client render_qa:: -- --test-threads=2` | 21 | 0 | 0 (1481 filtered out) |
| `cargo test -p elnath_client --test render_qa -- --test-threads=2` | 0 | 0 | 4, ignored: they need Vulkan, a desktop session and the bundled VRM |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |

## Callers checked

- `parity::evaluate`: called by `render_qa::Run::parity`, and by the unit tests in `render_qa/parity.rs`.
- `Run::parity`: only `parity_records_pairs_and_fails_the_run_on_a_mismatch` calls it. No step of `--render-qa` does.
- `Run::finish`: now writes a `parity` array to `render_report.json`. The hidden `fit` test expects it to be empty. That test did not run.

## Limitations

- No render pass reads surface IDs or linear depth back, or draws a Clay frame. The evaluator has only seen synthetic buffers. No Beauty/Clay parity of any real scene or avatar is proven.
- No GPU run, hidden or played.
