# Directional strand highlights in Hybrid hair

- Date: 2026-12-28 JST
- Tested commit: 0faa5308128802f1ffa7578b25fc8dc1c395a64e
- Base: main at 5dad7d1976338dc015f9216a77a65789d111143f
- Host: Ariels-PC, Windows 11 Pro, CPU only, debug build

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- silk --test-threads=1` | 68 | 0 | 0 ignored; 1052 filtered out by name |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets | 0 | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass (exit 0) | 0 | 0 |

Dependency build artifacts were copied from another worktree on the same host. Cargo compiled the Elnath crates here.

## What the new tests measure

They run a CPU copy of the shader math, and one of them checks that copy against the `silk.wesl` text.

- The crest and the tinted shoulder follow camera yaw of 0, ±30 and ±60 degrees without a single-step reversal.
- The strand direction is dP/dv, solved from the screen derivatives of both u and v. It stays within 1e-4 of the true strand when u is skewed by up to 1 radian, at strand leans of 0 and ±0.6 radians, including where the shading normal differs from the face.
- Constant u under a diagonal v, constant v, parallel or nearly parallel gradients, collapsed positions and non-finite derivatives all return the projected bone axis exactly. Mirrored u, v and pixel axes give the same strand.
- Strand light is capped at every pixel by what the ring gave up there, so Hybrid cannot outshine the old ring in any view.

Largest ratio to the old ring in any color channel, printed by the run on the tested commit:

| Case | Energy | Peak |
|---|---|---|
| All unpainted hair (`painted=0`) | 1.0000 | 1.0000 |
| All painted hair (`painted=1`) | 0.9683 | 0.9973 |
| Camera 45°, sun 50°, yaw 0, lean 0.6, base 0.03, dry, `painted=0`, `rooted=1` | 0.8908 | 0.9945 |

- Before the cap, the last case gave 1.92 times the energy and 2.52 times the peak in review. A separate Python model of the old formula gave 1.922 and 2.505.
- The grid has 3,600 cases: camera elevation -20, 0, 20, 45 and 70 degrees; sun elevation 10, 50 and 80; sun yaw 0, 30, 60, 120 and 180; lean 0 and ±0.6 radians; base 0, 0.03, 0.3 and 1; painted and rooted each 0 and 1. Hair is wet at yaw 30 and 120 and dry otherwise.
- Where black hair has almost no ring, a ratio means nothing. The test skips the ratio there and checks that the energy stays near zero. The per-pixel bound still runs on every case.
- The highlight cap still applies. Endfield and ZZZ keep their existing highlights. The Silk uniform stays 192 bytes.

## Callers checked

- `fragment` in `silk.wesl` is the only caller of `hair_ring`. It passes the UV strand direction for Hybrid and the bone axis for the other styles.
- The Endfield call to `strand_specular` is unchanged.
- No runtime Rust changed, so this adds no per-frame allocation and touches no simulation or replay code. `silk_style_cycling_does_not_change_journal_or_replay` passed.

## Limitations

- No GPU run, hidden or visible, and no human playtest. The RTX 2080 Ti turntable capture is pending the rollup pass.
- The assembled Silk shader was not compiled by Naga or a driver. Naga 30.0.2 accepted the changed hair functions and the helpers they call in a separate stub shader. The strict shader audit is a static check.
- Where the old ring is absent, the strands are absent too. They show inside the ring, its halo and the tinted sheen.
- The strand direction comes from per-triangle derivatives, so low-poly locks may look faceted.
- Strands nearly perpendicular to the head's up axis fall back to that axis.
- The energy and peak figures leave out procedural lock noise, which the cap also bounds, and use the highlight color of custom hair.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` were outside this slice. The rollup must update them.
