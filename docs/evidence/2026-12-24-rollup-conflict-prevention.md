# Rollup merge tool and per-slice evidence files

- Date: 2026-12-24 JST
- Tested commit: `7922dc9b934c3e7d533c8f3646731128b0002457`
- Base: `origin/main` at `01f682587b9267f8f1c71df203aaea9653027269`
- Host: Windows 11, CPU only, Python 3.14.7, Git 2.56.0

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p test_rollup_merge.py` | 22 | 0 | 0 |
| `python -I -B tools/rollup_merge.py --help` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 41 assets, 0 errors | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

The single test command ran just before the commit, on the same tool and test files. On the commit, the five test classes ran as parallel `-k` groups: 4, 10, 2, 2 and 4 tests.

## Callers checked

- CI's `architecture-map` job discovers `tools/test_*.py`, so it runs the new tests without a workflow change. The hosted job has not run yet.
- The command line ran on this repository in a temporary clone. Two slices each added a Rust function and an evidence file and rebuilt the architecture map. The second merge conflicted in the map alone. The tool rebuilt it, both tips became ancestors of `HEAD` and every configured check passed.
- A dry run against three old remote branches (`feat/m1-foot-slide-reduction`, `feat/m1-rhubarb-lipsync-cues`, `feat/m2-server-cli-help`) blocked all three and named the files. `docs/FEATURE_CATALOG.md` was among them each time. For `feat/m2-server-cli-help` it was the only file besides the map.

## Limitations

- No Cargo build or test ran, because another build was using the host. No Rust file changed.
- The other `tools/test_*.py` files were not run. None of them reads the changed files.
- The tool has not been used on a real wave or in the Orbis repository. Linux and macOS were not tested.
- Separate evidence files do not prevent conflicts in feature rows, `docs/SYSTEMS.md` or `docs/BACKLOG.md`. Those still stop a rollup.
