# Build hygiene Windows NTFS `grace=0` clock-skew lock fix

- Date: 2027-01-02 JST
- Tested commit: `aa63cd515bb25386134a0f97dd09ca63d146b861`
- Base: `origin/main` at `8b9628d255c75c7cead02465d4c9333f21208108`
- Host: Windows 11 x86_64, Python 3 (pure Python stdlib and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_build_hygiene.py" -v` | 51 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_dev_fast.py" -v` | 22 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `git diff --check 8b9628d255c75c7cead02465d4c9333f21208108..HEAD` | pass (exit 0) | 0 | 0 |

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard-library bugfix to `tools/build_hygiene.py` and `tools/test_build_hygiene.py`. Zero added dependencies.
- **Performance Pass:** Runtime 60 Hz CPU tick and 1080p GPU frame-time budgets are `N/A` (offline Python developer tooling and evidence documentation only; zero Rust, shader, asset or `Cargo.lock` changes, and simulation replay digests are untouched).
- **Good Coding Practices Pass:** Guards the `now - info.st_mtime < grace` age check in `lock_busy()` behind `grace > 0` so zero-grace probes (`acquire_worker()` and `clean_worktrees()` `.build_hygiene.lock` checks) probe actual non-blocking OS file locks instead of falsely reporting unheld files as busy when NTFS `st_mtime` sits ahead of `time.time()`, while positive grace (`LOCK_GRACE_SECONDS = 60`) still treats recently touched Cargo locks as busy. Adds deterministic regression test `test_lock_busy_grace_zero_tolerates_future_mtime_clock_skew` covering unheld acquisition at `grace=0`, active lock contention at `grace=0`, and busy enforcement at `grace=60`.

## Callers checked

- `tools/build_hygiene.py` (`lock_busy` callers `acquire_worker(..., grace=0)`, `clean_worktrees(..., grace=0)`, and `hold_locks` default `grace=LOCK_GRACE_SECONDS`): exercised across 51 tests in `tools/test_build_hygiene.py`, including `test_lock_busy_grace_zero_tolerates_future_mtime_clock_skew` and `test_cargo_starts_during_final_eligibility_check`.
- `tools/dev_fast.py` → `build_hygiene.trigger_post_build`: exercised across 22 tests in `tools/test_dev_fast.py`.
- `.github/workflows/ci.yml` (`python-tools` job): runs `test_build_hygiene.py`, `test_dev_fast.py`, `generate_architecture_map.py --check`, `audit_privacy.py`, and `audit_provenance.py`.

## Limitations

- Pure Python standard-library tool and evidence slice; no `cargo` build/test/clippy commands, hidden Vulkan GPU capture, or human playtest was run.
