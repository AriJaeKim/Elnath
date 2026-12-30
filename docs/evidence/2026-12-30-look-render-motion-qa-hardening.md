# Portrait contrast guard, diagonal face shade breaks and half-turn continuity (Engine Stream 17)

- Date: 2026-12-30 JST
- Tested commit: 8dbe3eb6e6776765518a889a9e246b95ca289f4d
- Base: main at 464021418f831b127c6b37e7364b5d750c11eb53
- Host: Windows 11, debug build, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | none |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | none |
| `cargo test --locked -p elnath_client -- look:: --test-threads=2` | 15 | 0 | 0 ignored, 1394 filtered out of the unit binary |
| `cargo test --locked -p elnath_client -- render_qa:: --test-threads=2` | 15 | 0 | 0 ignored, 1394 filtered out of the unit binary |
| `cargo test --locked -p elnath_client -- motion_qa:: --test-threads=2` | 31 | 0 | 0 ignored, 1378 filtered out of the unit binary |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (60 assets, 898 crates) | 0 | none |
| `git diff --check origin/main` | pass, exit 0 | 0 | none |

The integration test binaries (`motion_qa`, `qa_suite`, `render_qa`) matched no test under these three filters.

## Callers checked

- `look.rs`: `judge` is the caller of `contrast` and `Contrast::ratio`. The unit test exercises both functions on painted frames. `judge` itself was not run.
- `render_qa.rs`: the shade step of `--render-qa` calls `fraction`. Unit tests exercise `fraction` on synthetic frames, including a 45 degree ramp in both directions and a wide fade as the control.
- `motion_qa/continuity.rs`: `check` is used by `motion_qa`. The new tests call `check`, and the existing `motion_qa::` tests pass.

## Performance and coding practices

- All three paths are offline QA. None runs in play.
- `fraction` now sorts three step lists in turn instead of one, about twice as many steps in total. Its time was not measured.
- The half-turn rule adds one comparison per joint step and no allocation.

## Limitations

- No GPU run, hidden or otherwise, and no person played it. `--render-qa`, `--motion-qa` and the ignored GPU tests were not run.
- `max_step` can only rise or stay equal now that diagonals count. `MAX_FACE_STEP` (0.5) was not re-measured on a rendered face.
- The portrait limits (2,000 pixels, black backdrop under `1e-4`, more than half blown out, one face colour) were not checked against rendered portraits.
- A step is treated as a half turn only when `|w| <= 1e-6`. The jump around such a step is the smaller of the two readings, so a pop that could only be told apart by the direction of an exact half turn is not reported.
- The full workspace test suite was not run. Host RAM and CPU use were not sampled.

Rebase onto a9b14d0c merged only the index docs and regenerated ARCHITECTURE_MAP.md.
All three Rust files are byte-identical to tested 8dbe3eb6 (look:: 15/0, render_qa:: 15/0, motion_qa:: 31/0). No Cargo rerun.
