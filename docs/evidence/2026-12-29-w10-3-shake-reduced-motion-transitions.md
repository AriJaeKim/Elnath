# W10-3 · Pass 17 E46 reduced-motion transitions during recoil

- Date: 2026-12-29 JST
- Tested commit: b22cc5830b3409fd8f5e2a8a81784702f45bc11a
- Base: origin/main at 190cb3639929b3c0aedb5ea19fe2ec6526383adf
- Host: Windows 11 x86_64 CPU workstation

## Commands

PowerShell settings for Cargo checks

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1";
```

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `git fetch origin` and `git rev-parse origin/main` | Base verified | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bins shake -- --test-threads=1` | 5 | 0 | 0 ignored, 1292 filtered out |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), including staged evidence on rerun | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale test index | 0 |

## Callers checked

The inline test uses the existing Bevy stage and 16 ms frame helper. A heavy strike rotated the chase camera before reduced motion began in every case. On the final suppressed frame, the test omitted or doubled one position in [LightStrike, HeavyStrike, Guard, Guard], leaving the other positions intact. Each position ran with both faults and holds of one and five frames.

All 16 transitions passed. The PostUpdate shake system left translation, rotation and scale at REST throughout suppression and on the single empty release frame. The next light strike matched the full transform of an isolated light strike with nonzero rotation.

## Limitations

Performance metrics are N/A because only tests changed. No production, dependency, simulation or replay changes. No GPU run or human playtest. The rollup owner handles shared index regeneration and verification. Independent blind review remains pending.
