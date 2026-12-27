# Directional strand highlights in Hybrid hair

- Date: 2026-12-28 JST
- Tested commit: 49aa644df388bc6ef38d35e3f1b635c1bc50c259
- Base: main at 5dad7d1976338dc015f9216a77a65789d111143f
- Host: Ariels-PC, Windows 11 Pro, CPU only, debug build

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- silk --test-threads=1` | 67 | 0 | 0 ignored; 1052 filtered out by name |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets | 0 | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | 0 | 0 |

Dependency build artifacts were copied from another worktree on the same host. Cargo compiled the Elnath crates here.

## What the new tests measure

They run a CPU copy of the shader math, and one of them checks that copy against the `silk.wesl` text.

- The crest and the tinted shoulder follow camera yaw of 0, ±30 and ±60 degrees without a single-step reversal.
- The strand direction stays finite on zero, singular and non-finite UV derivatives, and matches across mirrored islands.
- Over the sampled views and hair tones, Hybrid's highlight reaches at most 0.9740 of the old ring's total energy and 0.9958 of its peak. These two figures were printed by a standalone run of the same test before its sphere samples were trimmed to the camera-facing side. The run on the tested commit passed the bounds but did not record the figures.
- The highlight cap still applies. Endfield and ZZZ keep their existing highlights. The Silk uniform stays 192 bytes.

## Callers checked

- `fragment` in `silk.wesl` is the only caller of `hair_ring`. It passes the UV strand direction for Hybrid and the bone axis for the other styles.
- The Endfield call to `strand_specular` is unchanged.
- No runtime Rust changed, so this adds no per-frame allocation and touches no simulation or replay code. `silk_style_cycling_does_not_change_journal_or_replay` passed.

## Limitations

- No GPU run, hidden or visible, and no human playtest. The RTX 2080 Ti turntable capture is pending the rollup pass.
- The assembled Silk shader was not compiled by Naga or a driver. Naga accepted the changed hair functions in a separate stub shader. The strict shader audit is a static check.
- The strand direction comes from per-triangle derivatives, so low-poly locks may look faceted.
- Strands nearly perpendicular to the head's up axis fall back to that axis.
- The energy and peak figures leave out procedural lock noise and use the highlight color of custom hair.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` were outside this slice. The rollup must update them.
