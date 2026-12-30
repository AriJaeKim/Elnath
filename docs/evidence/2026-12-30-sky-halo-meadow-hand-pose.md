# Thin-cloud solar halo, meadow opposition surge and bind-curl finger bounds

- Date: 2026-12-30 JST
- Tested commit: `3b6951dd03ff52cbce22cd91413abc0f93adc9e9`
- Base: `main` at `cb81c2a94aacb18838f6d4546389f07df63bfa20`
- Host: Windows 11, debug

- All four source/shader files are byte-identical to Round 2 tested commit `3b6951dd` (`hand_pose::` 22/0, `paint::` 16/0).
- Rebase onto `36a77987` merged only the index docs and regenerated `ARCHITECTURE_MAP.md`. No Cargo tests were rerun.

## Commands

`CARGO_BUILD_JOBS=4` and `CARGO_INCREMENTAL=0` for every Cargo command.

| Command | Passed | Failed | Skipped |
| --- | --- | --- | --- |
| `cargo fmt --all -- --check` | exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client hand_pose:: -- --test-threads=2` | 22 | 0 | 0 ignored |
| `cargo test --locked -p elnath_client --bin elnath_client paint:: -- --test-threads=2` | 16 | 0 | 0 ignored |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | current | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 0 findings | 0 | 0 |
| `git diff --check cb81c2a94aacb18838f6d4546389f07df63bfa20` | exit 0 | 0 | 0 |

## Earlier results, not rerun on the tested commit

On `7679a906c84d5379044ace54d34ceb0385f5d34d` (base `235cab613699aa9b68bd5a067a2d27862bae598c`, NVIDIA GeForce RTX 3050 Ti Laptop GPU):

- Full client suite: 1,364 passed, 0 failed, 9 ignored.
- Hidden-window `--smoke`: verified, Dawn / Breeze, Hybrid. The changed shaders compiled and rendered.
- `python -I -B tools/audit_provenance.py`: 0 errors.

The shader and paint files are unchanged since that commit. `hand_pose.rs` has since changed how knuckle bind curl is measured, so the full suite and smoke results do not cover that change.

## Callers checked

- `sky()` in `world.wgsl` is called from the sky branch of `forward.wesl`, which passes the light direction, light colour and cloud share.
- `opposition()` in `forward.wesl` scales the lit term of foliage and meadow surfaces.
- `Pose::sample`, `Hands::bind`, `blend_hands` and the tea path in `hand_pose.rs` use the bounded joint rotation.
- `bind_flex` is called only from `measure_bends`, which is called only from `Hands::bind`.

## Limitations

- No human playtest. The halo was not in the smoke frame, and neither the halo nor the surge was judged by eye or compared before and after.
- The key light is fixed at about 51 degrees elevation, so the ring centres on it, and no sun disc is drawn.
- The halo is at full strength only at Breeze cloud and in weather transitions that pass through thin cloud.
- Bind-curl compensation covers knuckle and middle joints, not tips or thumbs. It is tested on a synthetic rig, including tilted palms on both hands; Seraphina was not checked.
- No new fingertip-to-palm mesh check was added; the existing thumb clearance test covers the bundled gloves.
