# Post-build cleanup verification

- Date — 2026-12-30 JST
- Implementation — `ef173dafe53d3f39b59a9cc49422e3e66c70da50`
- Base — `60236421672157c4b79024f1f674d4f00d9c0bd4`
- Original baseline — Windows 11 Home x86_64 host
- Hardened implementation — Windows 11 Pro x86_64, Python 3.14.7, Git 2.56.0.windows.3

## Local checks

| Command | Result |
|---|---|
| `python -I -B -m unittest discover -s tools -p "test_build_hygiene.py"` | 41 passed |
| `python -I -B -m unittest discover -s tools -p "test_dev_fast.py"` | 19 passed |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 9 passed |
| `python -I -B tools/generate_architecture_map.py --check` | Current after regeneration, no map diff |
| `python -I -B tools/audit_privacy.py` | 0 findings across tracked files |
| `python -I -B tools/audit_provenance.py` | 898 crates and 60 assets, 0 errors |
| `git diff --check 60236421672157c4b79024f1f674d4f00d9c0bd4` | Passed |

All 69 tests passed with no skips. The tests used disposable directories and Git repositories. No developer worktrees were cleaned and no persistent hooks were installed.

## What the checks exercised

- A detached commit with no durable ref survived 72 hours of simulated inactivity. Empty branches, paused operations, missing registrations, protected caller paths, QA captures and active workers blocked cleanup. Branch deletion tests covered ownership filters and an expected commit mismatch.
- Windows lock probes confirmed that another handle could not acquire a Cargo lock during Git removal or cache eviction. Fixtures covered nested target triples, custom profiles, an external target, late locks, replaced files and junctions.
- Synthetic classic and split Cargo layouts exercised oldest-first eviction, the 75% target and preservation of a hot sibling. A real detached Python worker retained an aged file below budget. Explicit age eviction was tested separately.
- Temporary hook tests covered post-merge execution, idempotence and refusal of disabled, non-shell and external hooks. The build wrapper tests used mocked Cargo results for trigger behavior, opt-outs and exit-code preservation.

## Limits

The process-reference tests used simulated process listings. A process can use a checkout without exposing its path. Use `git worktree lock` to retain active work. Filesystem and Git checks cannot exclude all changes between validation and deletion. No POSIX run, full-size Cargo cache benchmark, Rust build, GPU run or human playtest was performed. The old implementation's timings do not describe this version.
