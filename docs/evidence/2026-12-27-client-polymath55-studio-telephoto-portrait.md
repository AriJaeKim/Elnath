# Studio Face telephoto correction

- Date: 2026-12-27 JST, verification completed 2026-12-28 JST
- Tested commit: `b449482d928c4fe6a50f2402855a32dcdb775489`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized dev/test profiles

## Commands

PowerShell environment for the Cargo checks

```powershell
$env:CARGO_BUILD_JOBS='1'; $env:RUSTC_WRAPPER=''; $env:CARGO_PROFILE_DEV_DEBUG='0'; $env:CARGO_PROFILE_TEST_DEBUG='0'; $env:RUST_TEST_THREADS='1'
```

Tests also used `$env:RUST_TEST_NOCAPTURE='1'` to record timings. Admission required at most 85% RAM and 90% CPU, with a 90% RAM abort threshold.

| Command | Passed | Failed | Ignored / skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client framing` | 36 | 0 | 0 ignored, 1012 filtered out |
| `cargo test -p elnath_client customizer` | 16 | 0 | 0 ignored, 1032 filtered out |
| `cargo test -p elnath_client render_qa` | 12 | 0 | 0 ignored, 1036 filtered out |
| `cargo test -p elnath_client longest_labels_stay_clear_of_their_neighbours` | 1 | 0 | 0 ignored, 1047 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0), both locales | 0 | 0 |
| `git diff --check HEAD^ HEAD` and `git diff --check` | both pass (exit 0) | 0 | 0 |

## Callers checked

- Studio (`K`) starts with the original views. Pressing `5` or clicking the localized Face 120mm button selects Face with telephoto, and toggling again keeps the Face orbit and zoom. Selecting any stock view clears the option. The live client test checks the lens and camera through `framing::choose`, `follow` and `Director::frame`, including exit to Full and closing Studio. Capture and photo regressions run under the framing filter.
- After `Shot::place_with_lens`, compute H by projecting the eye-to-head separation onto the camera's optical axis. At s = 1/3, b = sH/(1−s) = H/2 and the vertical FOV is 2 atan((1−s) tan(17°/2)) = 11.379660°, or 11.380° rounded. H = 2.453 m gives **1.2265 m**, which rounds to 1.23 m. Exactly 1.230 m requires H = 2.460 m. Both depths have numerical assertions.
- With the wall front at 3.5 m, the three-ray boom stops the eye at 2.85 m. The test checks the plane scale H tan(FOV/2) to 1e-6 m, immediate full obstruction, gradual recovery and a terrain ridge. A separate spring keeps this pullback out of the chase boom. The stock perspective projection receives the corrected FOV. No shader, uniform, dependency, simulation, profile or journal changes.

## Performance and coding checks

The counting allocator reported zero allocations for each batch of 4,096 helper calls. The s = 0 control took 148.8 µs total (0.036 µs/call), and s = 1/3 took 18.0568 ms total (4.41 µs/call) in the generated valley. These are single debug measurements of the helper. The disabled production path skips the helper entirely.

An earlier test exposed a one-frame fallback because interpolation can round 17° down one floating-point step. The guard now admits that step, and the test asserts strictly increasing FOV during toggle-off. The camera parity fixture freezes the player transform to remove sub-pixel differences from fixed-tick interpolation. Earlier iterations also encountered a locale asset hash mismatch and a disk-space build failure. Reusing the existing Face translation and reclaiming build-cache space resolved both.

## Limitations

- GPU captures, 1080p GPU timing, human visual review, index refresh (including architecture map regeneration and check), and independent blind review are deferred to rollup. The CPU checks do not reproduce the investigation's 58,313-vertex projection comparison or verify GPU image quality.
- The initial run covered the keyboard path and pointer clicks on the four stock views. The follow-up below adds the 120mm button. The named test filters exclude unrelated suites, including the four hidden render integration tests.

## Terrain clearance during recovery, 2026-12-28 JST

- Tested commit: `060ef6ee0a814b4c6450431e12396ecee5d5073d`
- Parent: `db62cc08f129f6c281df08a6cb9f8e6929f3c4c0`
- Same host and profiles as above, with `CARGO_INCREMENTAL=0` and at least 20 GiB free on the build drive at admission.

| Command | Passed | Failed | Ignored / skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client framing` | 37 | 0 | 0 ignored, 1012 filtered out |
| `cargo test -p elnath_client customizer` | 16 | 0 | 0 ignored, 1033 filtered out |
| `cargo test -p elnath_client render_qa` | 12 | 0 | 0 ignored, 1037 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check HEAD^ HEAD` and `git diff --check` | both pass (exit 0) | 0 | 0 |

`telephoto_spring_recovery_clears_a_ridge_between_ground_probes` starts fully compressed on a 2 m terrain grid. The 1.35 m crest at z = 4 m lies between clear probes at 3.875 and 4.125 m. Across 180 frames at 60 Hz, the minimum vertical clearance was **0.203095 m** with the original code (regression failed) and **0.250000 m** with the fix (required ≥ 0.25 m).

`telephoto` now sweeps to the actual spring endpoint, shortens the pullback along the optical axis at contact and stops outward velocity. The regression checks the head-plane scale each frame and verifies gradual recovery to the full 1.25 m pullback after removing the ridge. The customizer test uses Bevy pointer events to toggle Face 120mm on and off and checks the highlighted button and selected view.

Both 4,096-call batches allocated zero times. The disabled control took 177.1 µs and the enabled helper took 34.0212 ms (8.31 µs/call). The earlier enabled batch took 18.0568 ms. These single debug samples under different host loads do not establish a performance trend.

The first PowerShell wrapper dropped the Clippy argument separator. The direct commands above passed. One customizer overlay test used fallback avatars. The filters exclude all 18 integration tests. GPU and human review, index refresh and independent blind review remain deferred to rollup.
