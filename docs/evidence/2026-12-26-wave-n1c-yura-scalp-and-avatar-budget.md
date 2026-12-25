# Wave N1-C: Yura rear-scalp check and avatar triangle budgets

- Date: 2026-12-26 JST
- Tested commit: `514b5540b8b63c4c438386ca4b607158c3b721fe`
- Base: `origin/main` at `05f00b057dc48e1b32fed93da99fa6cd00f29dd7`
- Host: Windows 11, CPU only, debug build without debug info (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0`)

This replays slice `12ffd73d7270462cfa4956c231717ba0fa6f42d9` on the current `main` and fixes its blind-review findings.

## What changed

**Scalp check** (`motion_qa/scalp.rs`, `silk::scalp_role`)

- Head-weighted body skin above the cranium cut is now scalp, so losing the hair on the back of Yura's head fails. Every bound comes from the face mesh.
- Skin counts only behind the middle of the face mesh and within 80% of its cranium half-width. Bare ears painted with plain `skin` stay out. `concha` is never scalp.
- `Head` and `Skin` are scored separately and both need 98%. The reported `ratio` is the lower of the two. `visible_vertices` and `exposed_vertices` add both up, so `ratio` can be lower than those counts suggest.
- The camera aims at the face mesh alone, so added skin does not move the view.

**Avatar triangle budgets** (`tools/validate_props.py`, reused by `tools/optimize_meshes.py`)

| Tier | Warn above | Fail above |
|---|---|---|
| `hero_lod0` | 150,000 | 250,000 |
| `standard_lod0` | 80,000 | 120,000 |
| `lod1_mid` | 40,000 | 65,000 |
| `lod2_far` | 16,000 | 25,000 |

- `lod1_mid` and `lod2_far` compare against the inspected file's full triangle count. Runtime LODs are generated in-engine and these tools do not measure them. The help text says so.
- Budgets are reported with `--budget-report` and fail a run only with `--enforce-avatar-budget`. Default exit codes are unchanged.
- `--optimize --enforce-avatar-budget` judges only the packed file, before writing it. An oversized source that packs within budget succeeds. An oversized result exits 1 and writes nothing.
- `--budget-format` without `--budget-report` exits 2.
- Triangle strips and fans count as `max(0, n - 2)` in both tools.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- motion_qa:: silk:: --test-threads=4` | 66 | 0 | 0 (695 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client -- holdout:: --test-threads=4` | 11 | 0 | 0 (750 filtered out) |
| `python -I -B -m unittest discover -s tools -p "test_validate_props.py"` | 21 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_optimize_meshes.py"` | 16 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 (0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

Performance pass: the scalp check runs once per QA capture, never per frame or tick. The Python tools are offline.

Coding practices pass: one budget table and evaluator serves both tools. No dependency, asset or lockfile changed.

## Callers checked

- `--motion-qa` (`motion_qa.rs`) and `--qa-holdout` (`holdout::measure_scalp`) both build `Scalp` from `Meshes::pose`. The CPU tests exercise `Scalp` and `scalp_role` on both bundled avatars and synthetic heads. They do not run `Meshes::pose`.
- Both Python tools are command-line only. Their tests call `main`, with gltfpack replaced by a mock.

## Limitations

- No GPU run, hidden or visible, and no human playtest. The Vulkan tests were not run.
- The rest of the `elnath_client` tests and the other tool tests were not run.
- A bald patch in body skin on the outer 20% of the cranium's half-width, or in front of the middle of the face mesh, is not measured. Bare ears that rise from the top of the skull, such as cat ears, still count as scalp when painted with plain `skin`.
- `gltfpack` and the Khronos `glTF-Validator` are not installed here.
- `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are left to the rollup.
