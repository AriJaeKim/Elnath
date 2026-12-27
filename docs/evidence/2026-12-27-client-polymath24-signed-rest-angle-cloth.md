# Signed rest-angle bending for tailored garments

- Date: 2026-12-27 JST
- Tested commit: `769648fffb3758869cd20d4eb070ddc8dcc37921`
- Base: `origin/main` at `c46de5cffef35de37b8e57c448a314f3f9593fca`
- Host: Windows 11 Pro, AMD Ryzen 7 7800X3D, unoptimized test and dev profiles, debug info disabled, two build jobs and one test thread.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- secondary::cloth::tests --test-threads=1` | 35 | 0 | 1 release-only benchmark, `cloth_cost` |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- cloth_panels_follow_studio_rim_reset_and_pose_visibility scene_inspection_counts_skins_and_garment_layers qa_checks_leave_replay_and_the_existing_suites_alone --test-threads=1` | 3 | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 warnings | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 diffs | 0 |
| `git diff --check HEAD^ HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | — | stale tracked map (exit 1) | 0 |
| `python -I -B tools/generate_architecture_map.py --output $out` then the same command with `--check` | pass (both exit 0) | 0 | 0 |

The completed cloth test stdout with `RUST_TEST_NOCAPTURE=1` had SHA-256 `bfc9559dde45828448079eb957e14d66f2623627440e248f3d1d1f1cabc17df7`. Host load interrupted earlier attempts. The totals above come from one completed run.

## Callers checked

The existing Rust solver builds hinges in `Cloth::woven` from shared edges within each garment. `Skin::update` calls `Cloth::step`, which applies the signed angle constraint after distance links on each of four passes. Guide limits and contacts follow. The render tests exercised installation, visibility, reset and scene inspection. The motion QA test compared simulation digests with and without QA checks. No new dependency or simulation input was added.

Five focused tests cover topology, immutable cut geometry, signed finite differences, curvature recovery, projection bounds, pins, sleep, distance hold and wake. The skirt includes seven hinges along the wrap seam. The scarf keeps its light weave without angular constraints.

## Curvature recovery

From the same fitted standing pose, alternate rows were displaced in opposite directions, tapering from 12 mm at the hem to zero at pinned roots. After 12 fixed steps at 120 Hz, the test measured the RMS of the wrapped error from each signed cut angle. Both runs used the same distance links, damping and collisions. The control disabled only the angular constraints.

| Layer | Hinges | Off (rad) | On (rad) | Reduction |
|---|---:|---:|---:|---:|
| Skirt | 480 | 0.0102049 | 0.0043682 | 57.19% |
| Sleeve | 53 | 0.0245022 | 0.0041961 | 82.87% |
| Jacket | 53 | 0.0368368 | 0.0032562 | 91.16% |
| Pooled | 586 | 0.0161966 | 0.0042639 | 73.67% |

At the original 0.90 velocity retention, jacket overshoot reached 11.98 mm and failed the existing bound. At 0.86 for tailored fabric, it fell to 8.28 mm against 13.84 mm for the light scarf. The acceptance thresholds and light profile are unchanged.

## Performance and contacts

- The recovery run averaged 4,743.2 µs per fixed step with bending disabled and 7,925.3 µs enabled. These are elapsed times over 12 steps each on a busy host, including test instrumentation. They do not establish release frame cost.
- An awake step evaluated 2,344 hinges across four passes. Sleeping and far-held steps evaluated zero. Twelve warmed steps after resuming and 240 warmed steps with display fitting each recorded zero heap allocations.
- All eight ordered layer sweeps had zero crossings. The smallest layer gap was 1.505658 mm and the largest body residual was 0.0001094304 mm. All nine 144 Hz paths preserved identical solver history with and without display fitting and kept residuals below 0.01 mm.

## Limitations

The tracked architecture map and shared indexes are reserved for rollup. The temporary map (`$out`) passed verification. The slice still needs combined index checks and independent review before integration. The motion QA digest check does not compare complete avatar runs with bending toggled. No GPU capture, 1080p timing or human playtest was performed.
