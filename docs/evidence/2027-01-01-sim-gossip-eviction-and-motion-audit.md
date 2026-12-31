# Crowded gossip and motion contact totals

- Date: 2027-01-01 JST
- Tested commit: c74c6022128ade17ecdadef6682f0b26c8e61c61
- Base: origin/main at f903d64e3713e361ffb51e74fe56c46251d4bd03
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized test profile

## Commands

All Cargo runs used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. Python discovery used a temporary Python 3.14 environment with Pillow 13.0.0 for texture tests.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim` | 620 | 0 | 21 opt-in profiles and long sweeps |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 523 | 1 test with 2 errors (exit 1) | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*.py" -k test_detached_worker_runs_from_copied_tool` | 1 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check f903d64e3713e361ffb51e74fe56c46251d4bd03..HEAD` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim --test npc_memory_and_markets profile_npc_memory_and_order_book -- --ignored --nocapture` | 1 each on base and tested commit | 0 | 7 filtered each |

Discovery reported both a subprocess timeout and a cleanup file lock for the same detached-worker test. It passed alone. The initial implementation counted only retained reports, failing the 65-resident preallocation test. The amended commit counts all 4,160 distinct directed deliveries without allocating and retains at most 16 per listener.

## Callers checked

- `ResidentMemoryBank::propagate_gossip` received 20 distinct reports plus a duplicate from 21 speakers. Reversing speaker assignments retained the same 16 subjects in strength order. The lower slot won the tie. Original and restored banks produced identical save bytes.
- `tools/compare_motion.py::compare` checked synthetic paired captures with 1,200 ticks each. Tests changed each final-tick counter separately on both sides and rejected malformed vectors, empty totals and an absent enabled category.

## Performance pass

The existing 16-resident benchmark measured 1,000 gossip ticks at 265.654 microseconds per tick on base and 851.570 microseconds per tick on the tested commit. Both recorded zero heap calls and zero bytes. The latter ran alongside Python discovery. Wall time increased under concurrent load and the cause was not isolated. These single debug runs check the ordinary path and do not measure crowded throughput.

## Good coding practices pass

The existing sort, deduplication key and fixed ring remain authoritative. Only successful insertions consume the per-listener allowance. The comparator checks six unsigned 32-bit counts per tick against integer totals. No dependencies, save schema or journal changes.

## Limitations

Crowded rounds can change simulation digests compared with the old eviction behavior. Tests exercised headless snapshots and synthetic reports only. No desktop save interchange, GPU capture or human playtest. Independent review remains pending.

## Rebase Provenance (2027-01-01 JST)

- Rebased cleanly onto `origin/main` `e10e4c08845d0b7f299e8ef518bdaf13ed80cc25` (after PR #241 `cfbd8e40` and PR #243 `e10e4c08`).
- Conflict resolution touched `docs/ARCHITECTURE_MAP.md` (regenerated via `python -I -B tools/generate_architecture_map.py`) only.
- Rebased Commit 1: `7bc5d5095812e2c487f081821c68b5924f3e9a1b`.
- All three PR-owned code/test files (`crates/elnath_sim/src/npc_memory.rs`, `tools/compare_motion.py`, `tools/test_secondary.py`) are bit-identical to tested pre-rebase Commit 1 `c74c6022` (620 `elnath_sim` passed + 524 Python tests passed); combined headless CI against `e10e4c08845d0b7f299e8ef518bdaf13ed80cc25` is pending on this rebased HEAD.
- Re-verified `cargo fmt --all -- --check`, `generate_architecture_map.py --check`, `audit_privacy.py` (0 findings), `git diff --check`, and UTF-8 BOM-free encoding.
