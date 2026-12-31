# Tea harvest and interactive crafting

- Date: 2026-12-31 JST
- Tested commit: b30ac63c22d822a262f42f7c25006ff8e0a1046e
- Base: origin/main at 09389839bfe431c5a18938ea4a29535b3cda21f4
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized debug/test profiles

## Commands

Cargo used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2`, and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/generate_architecture_map.py` | pass (0), generated for tested commit | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (0) | 0 | 0 |
| `cargo test -p elnath_sim` | 609 | 0 | 21 ignored by default (profiles, long sweeps, race and recording limits) |
| `python -I -B tools/audit_privacy.py` | pass (0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (0) | 0 | 0 |

## Callers checked

- `Simulation::step` checks intents before applying them. `harvest_waits_for_craft_cancellation` arranges a ripe plot and a craft together, checks Water, verifies refusal with unchanged digest and picks a leaf after Cancel.
- `a_mastered_blade_beats_quick_craft_quality` checks pottery Finish through both check and step, verifies digest equality after refusal, then performs Work and finishes for XP. The suite also covers full-pack Finish, legacy quick craft and session save/restore parity.

## Performance Pass

Five direct runs of the mastery_craft test executable with `--exact full_pack_finish_neither_loses_nor_duplicates_items` on each revision gave median elapsed times of 404.4 ms before and 397.6 ms after (PowerShell Stopwatch, including launch and fixture setup). These are coarse timings on a shared host. The guards reuse the existing intent match and read a scalar on Finish, adding no allocations or per-tick session scans.

## Good Coding Practices Pass

The shared validation path protects both front ends. Save fields, the solver, quick craft, dependencies and journal encoding are unchanged. Formatting, lint and audits passed.

## Limitations

Recordings containing a newly disallowed action may fail replay at that tick. No terminal-to-desktop or reverse save exchange was run. No GPU run, human playtest or independent review was performed.

## Round 2 Fix (2026-12-31 JST)

- Rebased onto `origin/main` `7dce1d1df9122b2b1ada9aee45c5175f83901a87` and rebuilt Commit 1 as `0c90cdd800bf74463369af5e208af63e7bfc54e5`.
- **P1 Pottery early-Temper fix (`crates/elnath_sim/src/simulation/mastery.rs:321-327`):** Updated the `CraftStep::Finish` guard from `session.work_progress_bp == 0` to `session.work_progress_bp == 0 && !session.events().iter().any(|e| e.step == CraftStep::Work)`. This keeps `Start -> Finish` and `Start -> Temper -> Finish` refused while preventing a permanent soft-lock on Pottery `Start -> Temper -> Work -> Finish` (where firing-branch `Work` heats the kiln without advancing `work_progress_bp`), preserving save/replay bytes and restored sessions.
- **Added regression test (`crates/elnath_sim/tests/mastery_craft.rs`):** `pottery_finish_after_early_temper_requires_work_and_survives_restore` verifies refusal on `Start -> Temper -> Finish` (digest unchanged), acceptance after firing-branch `Work`, and bit-exact `Simulation::save` / `Simulation::restore` parity.
- **Index updates:** Added `check.rs` to `docs/SYSTEMS.md` Mastery craft sessions `Where` column, updated Finish-gate wording, and linked this evidence doc from `docs/BACKLOG.md` and `docs/FEATURE_CATALOG.md`.
- **Performance note:** Earlier timings above predate R2. When `work_progress_bp == 0`, Finish scans at most 64 stack-stored session events (zero allocations, no per-tick scans).
- **Verification status:** `cargo fmt --all -- --check` (Rust 2024), `generate_architecture_map.py --check`, `audit_privacy.py` (0 findings), and `git diff --check` passed locally on Commit 1; full `cargo clippy` and `cargo test` on Commit 1 (`0c90cdd800bf74463369af5e208af63e7bfc54e5`) run via GitHub Actions CI (pending at push time; earlier 609-test local run was on pre-R2 `b30ac63c`).
