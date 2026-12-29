# W13-2: craft panel pointer cancellation isolation (Pass 20 E52)

- Date: 2026-12-29 JST
- Host: Windows 11 x86_64 workstation
- Base SHA: `258538e0791333f6c1ee91cfd2964e6789a25eb8`
- Tested commit SHA: `c013e3d5e27c8a5958f0769a3e48b876d5fb5b2b`
- Change: one inline test, `craft_press_pointer_isolation`, in `crates/elnath_client/src/live/panels/craft.rs`. No production edits.

## Coverage

Twelve fresh trials: owner `Mouse` or `Touch(1)`, sender the owner or the other pointer, injected event `Cancel`, primary `Release` or `Click`. Each trial presses `Temper` on an active blade session with `StepOption::None`, injects the event, then clicks twice with the owner. Intent counts are (after injected event, first owner click, second owner click).

| Sender and event | Expected | Result |
| --- | --- | --- |
| Owner `Cancel` or `Release` | (0, 0, 0) | pass |
| Owner `Click` | (1, 0, 0) | pass |
| Foreign, any event | (0, 1, 0) | pass |

Every emitted intent matched `RECIPE_BLADE`, `CraftStep::Temper`, `StepOption::None`, `Catalyst::None`. No stolen press, duplicate or missing action was seen.

## Commands and results

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass |
| `cargo test --locked -p elnath_client --bins craft_press_pointer_isolation -- --test-threads=2` | 1 passed, 0 failed, 0 ignored, 1319 filtered out |
| `cargo test --locked -p elnath_client --bins live::panels::craft -- --test-threads=2` | 11 passed, 0 failed, 0 ignored, 1309 filtered out |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors, 60 assets, 898 crates |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check origin/main..HEAD` | pass |
| `git diff --name-only origin/main..HEAD` (at tested commit) | `crates/elnath_client/src/live/panels/craft.rs` only |

Cargo ran with `CARGO_BUILD_JOBS=2` and a target directory shared with other worktrees. Before the passing run, the focused test failed once at link time (LNK1104, test binary held by another worktree's test run) and was stopped repeatedly by the host RAM/CPU guard. No earlier attempt produced a test result. Both passing test outputs list the new test.

Skipped: full workspace tests and human playtest.

## Callers checked

- `on_step_press`, `on_step_release`, `on_step_cancel`, `on_step_click`: observers added by `register`, which the test calls.
- `StepPress::take`: used by the release, cancel and click observers.
- `track_presses`: runs in the `register` update chain; it can also clear a held press.
