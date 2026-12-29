# W13-1: cloth fold-angle and gradient covariance under uniform scale

- Date: 2026-12-29 JST
- Tested commit: `64882e9e9883185cccbc4a74536a71489e957b82`
- Base: `258538e0791333f6c1ee91cfd2964e6789a25eb8`
- Host: Windows 11 x86_64 workstation
- Change: one inline test, `signed_fold_uniform_scale_covariance`, in `crates/elnath_client/src/secondary/cloth.rs`. No production edits.

## Coverage

Five fold angles (0, 0.8, -0.8, PI - 0.0001, -PI + 0.0001) at uniform scales 0.125, 0.5, 2 and 8 about zero, compared with the unscaled cut.

- 20 finite angle comparisons within 1e-6 rad by `fold_error`, with the sign kept off zero.
- 80 gradient comparisons: `distance(scale * scaled_gradient, baseline_gradient) < 1e-5`.

No failing input was found.

## Checks

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass |
| `cargo test --locked -p elnath_client --bins signed_fold_uniform_scale_covariance -- --test-threads=2` | 1 passed, 0 failed, 0 ignored, 1319 filtered out |
| `cargo test --locked -p elnath_client --bins secondary::cloth -- --test-threads=2` | 60 passed, 0 failed, 1 ignored (`cloth_cost`, release benchmark), 1259 filtered out |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check origin/main..HEAD` | pass |
| `git diff --name-only origin/main..HEAD` | only `crates/elnath_client/src/secondary/cloth.rs` |

## Callers checked

- `dihedral`: `Bend::project` and the bend construction in the cloth pattern, plus module tests.
- `fold_error`: `Bend::project`, plus module tests.
- `Bend::project`: `Cloth::solve_bends`, called from the substep solve.

Not run: workspace-wide tests, GPU capture and human playtest.
