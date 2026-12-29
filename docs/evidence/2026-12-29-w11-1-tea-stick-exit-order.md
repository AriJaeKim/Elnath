# W11-1 — Cancel tea before a stick walk can restart it or sound a clink

- Date: 2026-12-29 JST
- Tested commit: 203853e114b0d687a72acb2d6c9d39662af7d0da
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation, unoptimized test profile

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins tea -- --test-threads=1` | 50 | 0 | 0 ignored, 1259 filtered out |
| `cargo test --locked -p elnath_client --bins walking_with_tea -- --nocapture --test-threads=1` (before and after) | 1 each | 0 | 0 ignored, 1308 filtered out each |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` (code and staged evidence) | pass (exit 0 each) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale shared map | 0 |

## Callers checked

Before the fix, with the new tests on the base, `cargo test --locked -p elnath_client --bins stick_movement_wins -- --test-threads=1` reproduced the restart (0 passed, 1 failed, 0 ignored, 1308 filtered out). With sample first, raw 0.16 and a fresh T started the idle clock.

The local Bevy schedule runs `input::read_pad` then chains `live::sample` and `tea::drink` in both orders. The 32 cases cross raw X of 0, 0.14, 0.16 and 1.0 with T up or newly pressed and idle or 25 ms before contact on a 50 ms frame. All 16 walks clear both clocks, calm and gait tea with no fresh TeaSip. The 16 still cases preserve toggling and contact. A new T starts tea after re-centering in both orders. The existing three-sip and replay tests are unchanged.

## Performance and coding practices

The warmed allocation test runs 10,000 starts and direct drink calls with a full stick and one test rig. Before and after used zero allocations on the calling thread. Elapsed time was 62.2018 ms before and 159.3398 ms after. The later sample was slower. These single debug samples include clock reset and system dispatch under different concurrent workloads, so they do not isolate the cost of the guard. The guard reuses the existing filtered vector. No dependencies, scheduling, movement, journal or simulation changes.

## Limitations

At raw 0.16 the filtered X is positive but truncates to zero millimetres per tick. The test checks filtered input and the public movement intent at zero camera yaw. It cannot inspect the private direction field directly. No GPU run, physical controller session or human playtest. The rollup owner handles shared indexes, including regenerating the map for the new stick call and line offsets. Independent blind review remains pending.
