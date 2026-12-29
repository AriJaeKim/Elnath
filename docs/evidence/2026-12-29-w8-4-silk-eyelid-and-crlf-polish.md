# W8-4: eyelid precedence and CRLF-safe shader test

- Code commit: `8f0d93365a32fe90be3faf4fee1bac3acc944a18`
- Base: `190cb3639929b3c0aedb5ea19fe2ec6526383adf` (`origin/main`)
- Host: Windows 11 x86_64 workstation

## Changes

Both are in `crates/elnath_client/src/silk.rs`.

- `part_paint` resolves any name with an `eyelid` token to `FACE` with an outline, so a trailing `Ribbon` or `Pearl` no longer wins. `paint_token` results still come first (`named_surface` is unchanged).
- `mapless_custom_faces_keep_a_soft_terminator` normalizes CRLF to LF before slicing `silk.wesl`.
- Assertions added for `Eyelid.Ribbon`, `Eyelid.Pearl` and `Ribbon.Eyelid`, inside an existing test, so the test count is unchanged.

## Checks

Environment: `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=""`, `CARGO_PROFILE_DEV_DEBUG=0`, `RUST_TEST_THREADS=1`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass |
| `cargo test --locked -p elnath_client --bins silk -- --test-threads=1` | 87 passed, 0 failed, 0 ignored, 1209 filtered out |
| Same test command with `silk.wesl` temporarily converted to CRLF, then restored | 87 passed, 0 failed, 0 ignored, 1209 filtered out |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings |
| `git diff --check origin/main..HEAD` | pass |
| `python -I -B tools/generate_architecture_map.py --check` | **fail**: map is stale |

## Open items

- `docs/ARCHITECTURE_MAP.md` needs regeneration: `silk.rs` line numbers and line count moved. This slice does not edit shared indexes; the rollup owner regenerates it.
- Not run: the full workspace tests, a GPU capture and a human playtest.
