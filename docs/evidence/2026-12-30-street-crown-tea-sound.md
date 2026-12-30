# Road crown parity, tea cup seating and porcelain ring-out

- Date: 2026-12-30 JST
- Tested commit: a0bbda470201319e12c33ca55ff51d01f64e27d4
- Base: main at f31544ede84639d7cc737737aadcf90433847c76
- Host: Windows 11, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client street:: -- --test-threads=2` | 12 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client tea:: -- --test-threads=2` | 13 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 32 | 0 | 2 ignored: one needs a local audio output, one is a release timing profile |
| `cargo test --locked -p elnath_client --bin elnath_client masonry:: -- --test-threads=2` | 35 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client scenery:: -- --test-threads=2` | 17 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client trails:: -- --test-threads=2` | 11 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors | 0 | 0 |
| `git diff --check origin/main HEAD` | pass (exit 0) | 0 | 0 |

## Measurements

The old road mesh was rebuilt in a throwaway script from its station list and 8 columns, then sampled against the crown height on the five cases of the new test. It was not run as Rust.

| Road width x length, crossings | Old worst error | Old centreline error |
|---|---|---|
| 2.68 x 23.68 m, none or one | 2.92 mm | 2.40 mm |
| 4.0 x 12.0 m, two | 2.92 mm | 2.40 mm |
| 3.68 x 7.0 m, two | 6.83 mm | 6.70 mm |
| 1.2 x 1.3 m, none | 5.80 mm | 5.60 mm |

The new mesh passes a 0.30 mm limit on every case in both orientations. The longitudinal stations caused most of the old error.

The old cup seat was 10 mm times the rig scale above the table of the saucer, while the well was 10 mm times the scale times the entrance weight. The gap was therefore 10 mm times the scale at the start of the entrance and closed as the weight reached 1.

The old clink had no jump and no non-finite sample. Its only non-exponential part was a 25 ms linear release, so the audible change is small.

## Callers checked

- `street::crowned_road`: the road caller in `scenery` and the wet setts test in `masonry`, through the module tests above.
- `tea::held_wares`: called by `tea::serve`. The new test calls it with a synthetic saucer and hand position. No test runs `serve` with a posed rig.
- `sound::ring_out_envelope`: called by `sound::synth` for `Cue::TeaSip`, which the new test renders.

## Limitations

No GPU run and no human playtest. The clink was not heard. The road mesh now has 17 columns and more rows; its frame cost was not measured.

- **Rebase note:** Rebased onto `d87c567de73a1af4a580038ad31365e77c98c462` (PR #186); `street.rs`, `tea.rs`, and `sound.rs` are byte-identical to tested commit `a0bbda470201319e12c33ca55ff51d01f64e27d4` (rebased code commit: `f7e8f5214da78fb8dfdcb1c34c919e307118b111`).
- **Rebase onto PR #189:** Rebased onto `25ce7e2bdb63ee43e3a980ddc036eef27b21169a`; `street.rs`, `tea.rs`, and `sound.rs` remain byte-identical to tested commit `a0bbda470201319e12c33ca55ff51d01f64e27d4` (rebased code commit: `dff0218b624a6ae8ee4c146dba4e66f99620554c`; Rust tests were not rerun after the disjoint docs-only rebase).
