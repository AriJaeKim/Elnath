# Engine Stream 20: basin rain distance, settled volume writes and panel text churn

- Date: 2026-12-30 JST
- Tested commit: a7735adb5b725686c54f035e5313fb08aa0bbfe1
- Base: main at 503f65dcfb5a9be5636b330b5f2c1a503aefb9a1
- Host: Windows 11, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`, no GPU or audio device used

Rebase note: All four Rust files are byte-identical to tested commit `a7735adb` (`sound::` 38/0/2, `hud` 35/0, `live::panels` 70/0).
Only the index docs were merged on `f7652cd7`, including regeneration of `ARCHITECTURE_MAP.md`. No tests were rerun.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client -- sound:: --test-threads=2` | 38 | 0 | 2 ignored (one needs a local audio output, one is a release timing profile) |
| `cargo test --locked -p elnath_client -- hud --test-threads=2` | 35 | 0 | 0 |
| `cargo test --locked -p elnath_client -- live::panels --test-threads=2` | 70 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main` | pass (exit 0) | 0 | 0 |

## Callers checked

- `sound::blend`, through the in-process fake mixer: settled beds and score receive no further sink writes, the basin bed follows the player's distance to the pool entity, and mute, bus gain and voice cap tests pass with five beds. Older voice count assertions now derive from `BedKind::ALL`.
- Focus panel refresh, through the panel test app: an XP update changes only the rows whose text differs.
- Craft panel refresh: a new render key with the same words changes no `Text`.
- Plots panel: no production change. It already built nothing while closed; a new test pins that and checks it opens with current data.
- Main HUD (`hud.rs`): inspected and left unchanged, since it already skips identical rewrites.

## Performance and good coding practices

- Sink volume writes stop once gains settle. Focus and craft refreshes mark fewer `Text` components changed. No frame or CPU timing was measured.
- One more looping bed is synthesized at startup and holds one `Critical` voice, so effects have 10 of the 16 voices instead of 11.
- No new dependency or asset. The basin loop is procedural.

## Limitations

- No GPU run and no listening run. The basin share, fade distance and loop timbre are unreviewed by ear.
- The pool is found by its `WaterOptics` material, so another water body using it would also drive the basin bed.
- Only the three test filters above were run, not the whole client or workspace test suites.
- Independent blind review is still pending.
