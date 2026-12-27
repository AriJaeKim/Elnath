# Normalized material-space shear for procedural cloth

- Date: 2026-12-27 JST
- Tested commit: `8c10dd10810d51464963d5d31b1537f467d917be`
- Base: `origin/main` at `ba28780574536b96a15bd3218d853ee8c43d525e`
- Host: Windows 11 Home, Intel Core i7-11370H. Two Cargo jobs and one test thread. Dev and test debug info disabled.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 warnings | 0 |
| `cargo test -p elnath_client -- cloth` | 43 | 0 | 1 ignored release benchmark (`cloth_cost`), 979 filtered out by `cloth` |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (both exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets and 898 crates (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | - | stale tracked map (exit 1) | 0 |
| `python -I -B tools/generate_architecture_map.py --output $out` followed by the same command with `--check` | pass (both exit 0) | 0 | 0 |

## Callers checked

`Cloth::woven` derives 462 inverse rest frames from the local cut positions. The weft follows the row edge on each half-cell, including the welded seam. The warp is perpendicular to it in the cut plane. Display UVs never enter the calculation. `Skin::update` drives `Cloth::step` at 120 Hz. After distance and signed bend projections, each of four passes projects the normalized dot product with a multiplier reset at the next active step. The new state belongs to the client. Simulation, journal inputs and dependencies are unchanged. The MIT PositionBasedDynamics strain-triangle method was a mathematical reference only.

Diagonal links stayed in place. In an optimized trial that removed both bias links per cell, p95 absolute shear was 0.17780989 running, 0.16485602 jumping, 0.11922282 dodging and 0.64176857 lifting the knee. Peak p99 elongation across axes on those motions was 0.667596%, 0.498247%, 2.822781% and 1.503932%, respectively. Keeping the diagonals met both strain thresholds. With diagonals, shear alone still let garment fitting stretch the yarn. The final variant also relaxes in-plane links during fitting, permits seam relief during contacts and refits displayed pins to their guides. If a link exceeds 1.4 times its cut length, fitting retries with the original 1.3 contact cap. Clearance has final priority. The body broad phase checks whether a plane perpendicular to the direction from the capsule axis to the face centroid separates all three vertices from both padded capsule endpoints. Ambiguous pairs still go through the existing exact feature test.

## Strain after fixed steps

`material_shear_and_tensile_strain_on_moving_panels` samples all 462 triangles after each of 240 fixed steps per fixture, including pins and contacts. The control clears the shear constraints and bypasses material relaxation, retaining the signed folds and diagonals. Both runs use the same rest frames. Each row has 110,880 samples per solver. Errors are nearest-rank percentiles of the absolute cosine and positive extension above unit length, separately for each material axis.

| Motion | p95 absolute cosine before | After | Reduction | p99 weft before / after | p99 warp before / after |
|---|---:|---:|---:|---:|---:|
| Run | 0.12227245 | 0.05749008 | 52.982% | 25.013781% / 1.402903% | 6.806743% / 0.339031% |
| Jump | 0.09016573 | 0.05805252 | 35.616% | 28.666759% / 1.431644% | 5.061603% / 0.312352% |
| Dodge | 0.13286981 | 0.03641455 | 72.594% | 29.999983% / 2.793074% | 19.642949% / 0.497842% |
| 84° knee lift | 0.27783805 | 0.13371453 | 51.873% | 30.193794% / 1.184487% | 11.347616% / 0.350463% |

A separate run of the base source in the optimized CPU harness matched the control to the precision shown except on dodge. There, base p95 shear was 0.13287123 and p99 warp elongation was 19.642925%. The reduction still rounds to 72.594%. The largest p99 elongation with the new solver was 2.793074% and the smallest reduction in p95 shear was 35.616%.

The run uses `running(t, 0.6)` at 4.5 m/s. The other traces use `Jump`, `ArmDodge` and `KneeLift`. These are solver measurements before display interpolation. The 3% bound applies to the 99th percentile. In a separate 120 Hz `ArmRun` stress probe with swinging arms, p95 shear fell from 0.21865299 to 0.13087915. P99 weft / warp elongation fell from 30.000019% / 29.999948% to 15.178525% / 7.736671%. Both axes still exceed 3% on that additional trace.

## Layered contact sweeps

Two seconds per sweep, sampled at 60 Hz with the 120 Hz solver. The before column uses the base revision's ordered `layered` fixture in the CPU harness. The after column uses the committed client tests with ordering enabled. Each run tests garment intersections and measures the minimum signed face-to-body gap over 121 frames. Positive gaps exclude body penetrations. Residual is the particle shortfall against the 3 mm safety margin, with a 0.01 mm test tolerance.

| Sweep | Crossings before / after | Body penetrations before / after | Minimum body gap in mm before / after | Minimum layer gap in mm after | Maximum residual in mm after |
|---|---:|---:|---:|---:|---:|
| Walk | 0 / 0 | 0 / 0 | 2.254881 / 2.252698 | 29.170275 | 0.000000000 |
| Dance | 0 / 0 | 0 / 0 | 2.2535472 / 2.2646933 | 29.809208 | 0.000034925 |
| Jump | 0 / 0 | 0 / 0 | 2.307549 / 2.2523255 | 3.0267835 | 0.000023749 |
| KneeLift | 0 / 0 | 0 / 0 | 2.2546947 / 2.250433 | 0.19878149 | 0.000031199 |
| ArmSwing | 0 / 0 | 0 / 0 | 2.2516289 / 2.2502801 | 1.5178677 | 0.000046100 |
| ArmRun | 0 / 0 | 0 / 0 | 2.2511222 / 2.2501798 | 1.5519857 | 0.000165310 |
| ArmJump | 0 / 0 | 0 / 0 | 2.2579246 / 2.2513793 | 1.607731 | 0.000027474 |
| ArmDodge | 0 / 0 | 0 / 0 | 2.299089 / 2.2500715 | 1.607731 | 0.000075903 |

The smallest measured layer gap was 0.19878149 mm during the knee lift, down from 2.9408634 mm on the base revision. The layers remained separate in all sampled frames. The unordered half of each test disables clearance as a positive control and is excluded from this baseline comparison.

## Performance

Elapsed microseconds per active four-panel avatar step at 120 Hz. Each timing is the median of five timed runs after one warmup, alternating revision order. Each group averages its traces equally within a run before taking the median. The delta is the difference of medians.

| Trace | Base (µs) | Updated (µs) | Delta (µs) |
|---|---:|---:|---:|
| Four strain fixtures | 854.0165 | 908.9180 | +54.9015 |
| Eight layered sweeps | 1176.2278 | 895.0064 | -281.2214 |
| All nine unique traces | 1095.1887 | 891.3580 | -203.8307 |
| Run | 446.8763 | 830.0721 | +383.1958 |
| Jump | 418.6275 | 636.5671 | +217.9396 |
| ArmDodge | 1933.4121 | 1118.6542 | -814.7579 |
| KneeLift | 608.9367 | 1030.5483 | +421.6116 |
| Walk | 369.6779 | 535.9817 | +166.3038 |
| Dance | 424.4733 | 577.5138 | +153.0405 |
| ArmSwing | 3316.8329 | 1385.6996 | -1931.1333 |
| ArmRun | 1732.4025 | 1306.9025 | -425.5000 |
| ArmJump | 612.4600 | 554.6575 | -57.8025 |

The four-fixture average stayed within the additional 120 µs target. The mean across the five runs also met it, going from 858.0473 to 918.5390 µs (+60.4917). Run, jump, knee lift, walk and dance individually exceeded the target. The largest savings were in arm swing and dodge. These measurements do not establish a per-motion time bound.

The temporary harness used `rustc --edition=2024 -O`, local `glam 0.33.12`, and the solver, contact, ThreadFit and motion fixture functions from each revision with minimal compatible anchor and transform containers. For each trace it constructed `Cloth::pattern()`, reseeded at time zero and supplied 240 poses at `i * H` for i from 1 through 240. Before each timed call it cleared the quiet counter on both solvers to exclude sleep during stationary tails and asserted that each step remained active. `Instant` measured just `black_box(&mut cloth).step(&pose)`, excluding pose generation, initialization, display fitting and Bevy scheduling. The correctness tests used normal sleep behavior.

## Coding and regression checks

- The cut frame tests check both triangulation halves and the seam, unchanged bases after reset, reseed and teleport, and fresh multipliers. The projection tests cover scale, pinned vertices, degenerate input and collapse.
- Step scratch storage is reserved during construction. The allocation counter measured zero allocations on first contact, knee lift, dodge and warmed step/display paths. Sleep and distance holds skip the material solve.
- The twelve-step curvature test on the updated solver measured pooled RMS error of 0.0145985 rad with signed bends disabled and 0.0034486 rad with bends enabled (76.38% reduction). The 144 Hz clearance, display pin tracking, history, teleport and wake checks passed.
- The cloth filter selected 44 tests in the main binary. It excluded 961 tests there and 11, 3 and 4 in the three integration binaries. No integration test matched.

## Limitations

The four tracked indexes are reserved for rollup. The tracked architecture map check reports stale cloth counts, line references and calls. Generation and verification used a separate temporary output without modifying any tracked index. Independent blind review, the full workspace suite, combined rollup gates and the ignored release benchmark remain outstanding. The isolated CPU measurements do not establish full-client frame cost. No hidden GPU run or human playtest was performed.
