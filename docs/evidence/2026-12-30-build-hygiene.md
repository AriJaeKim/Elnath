# Post-build cleanup verification

- Date — 2026-12-30 JST
- Tested implementation — `b233cffffa03aad30a421454b9fbfdc0cd69fec2`
- Base — `60236421672157c4b79024f1f674d4f00d9c0bd4`
- Environment — Windows 11 Pro x86_64, Python 3.14.7, Git 2.56.0.windows.3

## Local checks

| Command | Result |
|---|---|
| `python -I -B -m unittest discover -s tools -p "test_build_hygiene.py"` | 49 passed |
| `python -I -B -m unittest discover -s tools -p "test_dev_fast.py"` | 19 passed |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 9 passed |
| `python -I -B tools/generate_architecture_map.py --check` | Current after regeneration, no map diff |
| `python -I -B tools/audit_privacy.py` | 0 findings across tracked files |
| `python -I -B tools/audit_provenance.py` | 898 crates and 60 assets, 0 errors |
| `git diff --check 60236421672157c4b79024f1f674d4f00d9c0bd4` | Passed |

All 77 tests passed with no skips. The tests used disposable directories and Git repositories. No developer worktrees were cleaned and no persistent hooks were installed.

## Lock budget and scan counts

The default Cargo lock budget is 15 seconds per sweep across checkouts. Inventory and initial lock discovery run before the clock starts. A controlled clock with `--max-sweep-seconds 1` stopped eviction after one of two eligible files. The log recorded `"budget_exceeded": true`, another handle acquired the released lock and the next sweep removed the remaining file. A separate test advanced the clock five seconds and verified that the periodic scan caught a new lock in an unrelated profile.

With 130 one-byte files aged 72 hours in disposable `target/debug/deps` directories, `clean-rust-cache --force-age-evict` removed all 130 files on both revisions. Counting `lock_snapshot` calls with a wrapping mock and a real monotonic clock gave 131 full scans at `068a0cd78c3f4b95a8def5324b75e474c1015f48` and one at the tested implementation. This measures scan frequency on a small fixture.

## What the checks exercised

- A detached commit with no durable ref survived 72 hours of simulated inactivity. Fast-forward-only branches, paused operations, missing registrations, protected caller paths, smoke and online captures and active workers blocked cleanup. The tests verified explicit capture removal with `--force-dirty` and continued branch pruning after a simulated Git refusal.
- Windows lock probes confirmed that another handle could not acquire a Cargo lock during Git removal or cache eviction. Fixtures covered nested target triples, custom profiles, an external target, late locks, replaced files and junctions.
- A lock created during the final Git eligibility check prevented removal. In a synthetic classic Cargo layout, both freshness markers were gone when removal of a generated file failed. Split layouts exercised oldest-first eviction, the 75% target and preservation of a hot sibling. A real detached Python worker retained an aged file below budget.
- A temporary Git post-merge hook probed a failing `python3` stub and ran the fixture script through `python` with the `post-build` argument. Other tests covered idempotence and refusal of disabled, non-shell and external hooks. The build wrapper tests used mocked Cargo results for trigger behavior, opt-outs and exit-code preservation.

## Limits

The process-reference tests used simulated process listings. A process can use a checkout without exposing its path. Use `git worktree lock` to retain active work. Filesystem and Git checks cannot exclude all changes between validation and deletion. A new lock outside the current artifact's parent chain may wait until the next full scan for detection. The deadline is cooperative and cannot interrupt a running Git removal or filesystem call. No POSIX run or full-size Cargo cache benchmark was performed. Rust formatting, Clippy, replay, GPU and playtest checks do not apply to this Python tooling and documentation change.
