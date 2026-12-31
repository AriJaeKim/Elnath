# Partial movement acknowledgements and Atlas living revisions

- Date: 2027-01-01 JST (Wave N slot dated 2026-12-31)
- Tested commit: 862a6644d55dd316faba2116e96e2bf0484f5cd4
- Base: origin/main at f903d64e3713e361ffb51e74fe56c46251d4bd03
- Host: Windows x86-64, unoptimized dev and test builds

## Commands

Cargo used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (0) | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass (0) | 0 | 0 |
| `cargo test -p elnath_net` | 283 | 0 | 12 (3 timing profiles, 8 live PostgreSQL cases without a configured database, 1 sustained loss test) |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 520 | 2 (cache-lock assertion and missing PIL import, exit 1) | 0 |
| `python -I -B -m unittest discover -s tools -p test_build_hygiene.py -k test_existing_lock_held_and_new_lock_aborts_next_eviction` | 1 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_textures.py"` in a temporary venv with Pillow 13.0.0 | 4 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0), zero findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (0), 60 assets and 898 crates | 0 | 0 |
| `git diff --check f903d64e3713e361ffb51e74fe56c46251d4bd03..HEAD` | pass (0) | 0 | 0 |

Discovery reported 522 tests including the failed module import. The cache-lock failure did not reproduce in isolation. Both hygiene files match the base. The isolated interpreter omitted the user installation of Pillow. The two targeted runs bring the total to 525 distinct passing Python tests across runs. Full discovery was not rerun.

## Callers checked

- Inspected desktop `online::send` and `online::present`. They submit the requested duration and supply the owner checkpoint to `Prediction::frame`. The server consumes a tick before reporting the remaining count. Tests advance a six-tick hold across delayed checkpoints, continue predicting after the first acknowledgement, and check body, history length and visual error through completion for ordinary and wrapping sequences. A separate test checks smoothing at 1,000 mm and snapping at 1,001 mm.
- Compared the Atlas audit with `Atlas::restore`. Synthetic schema-1 saves cover omission, zero, the current revision, out-of-range integers, booleans, a float, a string and null.

## Performance and coding practices

- Measured with Rust `size_of` on this target. The original tuple and new step each occupy 12 bytes, so 120 reserved entries still use 1,440 bytes of element storage. The deque evicts before insertion and retains in place. Replay can now perform additional terrain sweeps for outstanding hold ticks within the same 120-step bound. No CPU timings were taken.
- Reused the wrapping sequence comparison, movement predictor and strict integer range checker. No new dependencies, wire changes, simulation writes or save format changes.

## Limitations

The offline audit checks structure. Digest verification and region consistency remain with Rust restore. No desktop build, GPU run, human playtest or cross-frontend save round trip. Independent review and CI remain pending.

## Rebase Provenance (2027-01-01 JST)

- Rebased cleanly onto `origin/main` `cfbd8e405872b7973841710f754711eab5728831` (after PR #241 `cfbd8e40`).
- Conflict resolution touched `docs/ARCHITECTURE_MAP.md` (regenerated via `python -I -B tools/generate_architecture_map.py`) only.
- Rebased Commit 1: `991a6e585fb78bb63509b629730dc8cdbea896cc`.
- All three PR-owned code/test files (`crates/elnath_net/src/movement.rs`, `tools/audit_save_compat.py`, `tools/test_audit_save_compat.py`) are bit-identical to tested pre-rebase Commit 1 `862a6644d55dd316faba2116e96e2bf0484f5cd4` (283 `elnath_net` passed + 525 Python tests passed); combined headless CI against `cfbd8e405872b7973841710f754711eab5728831` is pending on this rebased HEAD.
- Note: top-level Atlas `living_rev` validation is now audited; populated region `living` and crafter living-state keys (`REGION_DELTA_OPTIONAL_KEYS` / `CRAFTER_OPTIONAL_KEYS`) remain tracked for a follow-up.
- Re-verified `cargo fmt --all -- --check`, `generate_architecture_map.py --check`, `audit_privacy.py` (0 findings), `git diff --check`, and UTF-8 BOM-free encoding.
