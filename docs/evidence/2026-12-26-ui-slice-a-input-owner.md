# UI input isolation, Slice A

- Date: 2026-12-26 JST
- Tested commit: `e380e5d02c2b007847df3dd1704e680ebfd5f552`
- Base: `origin/main` at `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`
- Host: Windows x86-64, Intel Core i7-11370H, CPU-only unoptimized test and dev profiles. `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `RUST_TEST_THREADS=2`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo test -j 2 -p elnath_client --bin elnath_client input_owner` | 8 | 0 | 0 ignored, 880 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client panels::` | 16 | 0 | 0 ignored, 872 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client practice::` | 18 | 0 | 0 ignored, 870 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client live::` | 78 | 0 | 0 ignored, 810 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client dialogue::` | 14 | 0 | 0 ignored, 874 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client framing::` | 21 | 0 | 0 ignored, 867 filtered out |
| `cargo test -j 2 -p elnath_client --bin elnath_client tea::` | 6 | 0 | 0 ignored, 882 filtered out |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings across 523 tracked files | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 58 assets | 0 | 0 |
| `git diff --check` and `git diff --check origin/main..HEAD` | both pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale (exit 1) | 0 |

The five requested filters covered 110 distinct tests. Adding framing and tea brought the total to 137 distinct passes across 161 overlapping test executions. No test selected by these filters was ignored.

## Callers checked

- `RegionPlugin` resolves input after keyboard and gamepad processing and before pointer events or gameplay sampling. Studio takes precedence over Photo, which takes precedence over one interactive panel. Gameplay receives action keys only when none of these owns input. Simultaneous toggles choose Civics, Plots, Focus in that order.
- A seeded Bladesmith candidate runs `P → Tab → Tab → Enter → F10 → Enter`. The warning clears, both queue slots stay empty, specialization remains unchanged and the journal records no advancement. A separate case fills both slots between fixed ticks before losing ownership.
- `Y → F10 → 5` and `B → F10 → L` submit nothing. Both panels remove their roots before Photo updates the HUD. The tests check shared slot and Tab keys, Studio takeover, generation changes and fresh submissions after exit.
- `live::sample`, practice, tea and the real Craft pointer observer receive simulated input. Entry, active and exit frames block action keys and Craft clicks while preserving walking. A click in gameplay queues a craft step. Existing walking replay, repeated interaction and dialogue tests passed. The rig stress test now jumps between Studio edits so it still exercises landings.

The initial Plots and Civics regression exposed a deferred-command race when Photo targeted a despawned root. Ordering root removal before the camera update fixed it. The table records the final code commit.

## Performance and limitations

A temporary timing probe in the CPU client fixture ran 100 warm-up schedules and nine batches of 1,000 idle `PreUpdate` schedules. Median elapsed time per schedule was 153.609 µs on the base and 219.584 µs with the change, before removing the probe. These are whole-schedule debug measurements under variable concurrent host load. They do not isolate the resolver. The routing test measured zero heap allocations across 1,000 decisions.

Host CPU samples exceeded 90% during concurrent work. The live test process was limited to two logical processors at below-normal priority. No GPU run, human playtest, full workspace suite or independent blind review was performed here. No save format or simulation code changed, so no new cross-client save check was run. The rollup owns the four index updates, architecture-map regeneration and verification, and independent review before merge.

## Review Fix Verification

Tested code commit `84c30366b08dd54603566b1f046ebfb5c4e0e54a` on 2026-12-26 JST. All three CPU regressions failed before the fixes and passed afterward.

- **P1, profile smoke.** The real gather script opens Studio with K and keeps F active across frames. At frame 12 the inventory has two materials and Foraging is level 1. No GPU readback or human playtest was run.
- **P2, practice.** Fixed ticks put a light strike into recovery and buffer a heavy strike. Entering Studio or Photo clears the buffered strike while the light strike finishes.
- **P2, Craft.** A press during Focus followed by release in gameplay submits nothing. Opening and closing Focus during a gameplay press also invalidates it. Release and cancellation disarm the button, and a fresh gameplay click still submits.

| Check | Result |
|---|---|
| `cargo test -j 2 -p elnath_client --bin elnath_client -- input_owner panels:: practice:: live:: smoke::` | 102 passed, 0 failed, 0 ignored, 0 measured, 789 filtered out |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | Exit 0, 0 warnings |
| `cargo fmt --all -- --check` | Exit 0, 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | Exit 0, 0 findings across 524 tracked files |
| `git diff --check` | Exit 0, 0 whitespace errors |

Cargo rejected the second positional filter, so all five filters were passed to the test runner after `--`. The overlapping pass counts were 11 for `input_owner`, 16 for `panels::`, 19 for `practice::`, 80 for `live::` and 3 for `smoke::`.

The tracked architecture map remains stale (`python -I -B tools/generate_architecture_map.py --check`, exit 1). A separate map generated under `target/` passed its matching `--check`. The rollup retains the tracked index updates.
