# Release idle view corrections and trim dormant catch-up work

- Date: 2026-12-30 JST
- Tested commit: 015b57765a0b4c21094daeaab93d0542b79bc3ba
- Base: main at f31544ede84639d7cc737737aadcf90433847c76
- Host: Windows 11 x86_64, debug tests on a Ryzen 7 7800X3D; release timings on an i7-11370H
- The two elnath_sim test rows and the timings were run at dd6795538b445bb63d571a31d0a263ff08895113. No elnath_sim source changed after it.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client -p elnath_sim --bin elnath_client --lib --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client expression:: -- --test-threads=2` | 31 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client qa:: -- --test-threads=2` | 43 (the filter also matches `motion_qa::`) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib simulation::step:: -- --test-threads=2` | 6 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib -- --test-threads=2` | 305 | 0 | 4 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors | 0 | 0 |
| `git diff --check origin/main HEAD` | pass (exit 0) | 0 | 0 |

The clippy line differs from the one requested, which passed `--tests` twice. Cargo rejects that before building.

## Performance

`Simulation::fast_forward` on the three-resident test hamlet, release build. Base and new test binaries ran alternately, four times each. The timing test was temporary and is not committed.

| Span | Base best run | New best run |
|---|---|---|
| 10 game days, 201 samples per run | 297 to 299 µs | 223 to 226 µs |
| 1,000 game days, 15 samples per run | 40.6 to 41.1 ms | 33.1 to 33.5 ms |

The state digest after 10 days and after 1,000 days was the same on both, checked in separate runs.

Active stepping (the reused destination) was not timed. GPU time, draw calls and triangles: N/A, no shader or geometry change. Warm expression tests make no heap allocation over 1,000 release and rewrite cycles, or over 1,000 cycles that reacquire a correction under an active emotion.

## Callers checked

- `expression::animate` to `Performance::advance` to `correct_view`: CPU fixtures through `advance` and the VRM morph bind pass. The six channels are each checked active, suppressed, released and reacquired while an emotion suppresses them.
- `qa::hold_eyes_open`, registered for the QA suite and the non-suite smoke capture: unit tests only.
- `Atlas::cross` to `fast_forward`, and `Simulation::step`: the `elnath_sim` library tests.

## Limitations

- No GPU or smoke capture was run and nobody played it. No bundled rig has the brow or cheek shapes.
- Goodwill is not cached per day as first proposed. Trust grows while residents talk, so a day's cached sum would change when a dusk gathering starts. It is instead summed only when `LocalEvents::advance` can read it.
- Workspace tests outside the listed filters and the `elnath_sim` library were not run.

- **Rebase note:** Rebased onto `d87c567de73a1af4a580038ad31365e77c98c462` (PR #186); `expression.rs`, `qa.rs`, and `crates/elnath_sim/` are byte-identical to tested commit `015b57765a0b4c21094daeaab93d0542b79bc3ba` (rebased code commit: `e106889396983597803f896496ca2bcc9eaf9432`).
- **Rebase onto PR #192:** Rebased onto `235cab613699aa9b68bd5a067a2d27862bae598c` (disjoint from `expression.rs`, `qa.rs`, and `crates/elnath_sim/`); rebased code commit `717d5015f8915da78e3fc7f90e3ba9c3791dcf73` is byte-identical in those files to tested commit `015b57765a0b4c21094daeaab93d0542b79bc3ba`.
