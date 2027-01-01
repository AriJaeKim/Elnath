# Beauty/Clay parity and a wider turntable in the render QA modes

- Date: 2027-01-02 JST. The pre-rebase runs were 2027-01-01 23:34 to 2027-01-02 00:16 JST
- Tested commit: afa2b976e76322bb8807b4677d591963658ba8e6
- Base: main at 2ab6e2c0277cee9e4085e219d3637cdebd38b7f0
- Pre-rebase commit: 3c47898b173522d72bcb02f30fd64a3401d76e86 on 511720abe5c7253a270fc061bbdd9f1b8d9fe844
- Host: Windows 11, RTX 2080 Ti, Vulkan, debug build, `CARGO_BUILD_JOBS=2`

## Commands

Run on the tested commit:

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client render_qa -- --test-threads=2` | 26 | 0 | 1,608 filtered out |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |

Run on the pre-rebase commit only, not repeated:

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=4` | 1,617 (derived) | 0 | 11 ignored |
| `cargo test --locked -p elnath_client --test qa_suite --test render_qa -- --ignored --nocapture --test-threads=1 hidden_holdout hidden_prepass` | 3 | 0 | 4 filtered out |
| `python -I -B -m unittest discover -s tools -p "test_compare_qa_reports.py"` | 10 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 12 | 0 | 0 |

The full client run exited 0, but the log wrapper cut off its total line. 1,617 is the 1,628 tests it started minus the 11 that the same binary lists as ignored.

The rebase did not change this slice's patch: `git diff <base> <commit> -- crates README.md | git patch-id --stable` gives `594ddc81e3790f5ad22a94686269dcc10f38366e` for both commits. The full code tree did change, because the new base adds #259 (client help, HUD, framing and input files) and #260 (simulation melee).

## Hidden GPU captures

Taken on the pre-rebase commit.

| Capture | Parity pairs | Mismatched pixels (coverage, ID, depth) | Seeded angle | Report SHA-256 |
|---|---|---|---|---|
| `--qa-holdout`, Yura | 10 of 10 | 0, 0, 0 | +18° | `3f5da18e8929b1a16b9265f40de8e1c22b1287826976f8264e023a70bccf6813` |
| `--qa-holdout`, Aster | 10 of 10 | 0, 0, 0 | +74° | `e710e83ae5c24bc5db0740bf726647234cf40346a89604a427f68de1a4469362` |
| `--render-qa`, `fit` | 2 of 2 | 0, 0, 0 | none | `c808bbd853bda14fd60bca31669f15c84182396b8cc1668cffa7e5ab8101a947` |

- Lowest left/right ratio at ±90°: 96% on Yura and 86% on Aster, both mirror Dice.
- The tightest result is Aster's median width at ±30°: 77% against a 75% floor.
- Two Clay frames, Yura at +45° and Aster at +90°, were opened. Each shows one flat grey figure and no foot-shadow discs.

## Callers checked

- `--qa-holdout`: `main` hashes the avatar, `Sweep::new` picks the angles, and `Sweep::record` passes each pair to `parity::judge`, which calls `parity::evaluate`. Exercised by the CPU tests in `holdout.rs` and both hidden turntables.
- `--render-qa`: `Run::analyze` passes the face and body pairs to the same `judge`. Exercised by `parity_steps_pair_each_view_and_report_a_moved_vertex` and the hidden `fit` run.
- `--motion-qa` keeps its six angles. Its unit tests pass. Its GPU run was not repeated.
- Simulation, replay and saves: no file under `crates/elnath_sim` changed. The Yura turntable also compares its scene against an independent solo replay.

## Slice gates

- Performance: normal play runs none of this code. Clay and the CPU raster run only in the two QA modes. The turntable now takes 20 frames instead of 6. The two turntable tests took 137 s together and `fit` took 285 s. Frame time was not measured.
- Good coding practices: both modes share one `judge`, one Clay pass and one raster. Missing geometry, a blank Clay frame and an unreadable avatar are reported as failures. No dependency was added.

## Limitations

- Part IDs and depth come from the posed triangles on the CPU, not from a GPU ID or depth readback. Alpha cutouts, soft tissue moved in the shader and unskinned meshes are not compared.
- The Clay image must draw at least half of the covered pixels. That catches a blank frame, not a small missing part.
- `tools/compare_qa_reports.py` ignores the new `seeded` and `parity` fields.
- The seeded angle is fixed for a given avatar file. It changes only when the file changes.
- The GPU runs were hidden. They predate the rebase, so they do not cover this slice together with #259 and #260. No person played this build or reviewed the captures. The other ignored GPU tests were not run.
- CI does not build the client, so the client results above are local only.
