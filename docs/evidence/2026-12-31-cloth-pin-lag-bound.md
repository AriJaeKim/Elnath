# Bounded cloth pin lag, hold and put-back passes

- Date: 2026-12-31 JST
- Tested commit: 5ebe87ac495d62bc0cc44a6522ba178f619220d8 (rebased from 855026ce2ef0248de0201b0d8aefc10e5e1445be onto main; `crates/elnath_client/src/secondary/cloth.rs` bit-identical, only `docs/ARCHITECTURE_MAP.md` regenerated)
- Base: main at 7d13cc08c96324cf6e1320dbc48d71af4262e54f
- Host: Windows 11 desktop, CPU only; debug profile, with `opt-level=3` for `elnath_client` in the timing runs

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | none |
| `cargo clippy -p elnath_client --bin elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | none |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 255 | 0 | 3 ignored; 1247 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client --config "profile.test.package.elnath_client.debug=0" --config "profile.test.package.elnath_client.opt-level=3" secondary::cloth::tests::swept_ -- --test-threads=1 --nocapture` (three runs) | 5 in each | 0 | 1500 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | none |

`a_held_pin_is_bounded_and_released_against_its_anchor_mid_step` steps two faces made of pins through `Cloth::step`. With the anchor-path start switched off locally, it failed at substep 2 with the held pin at a height of 20 mm and its anchor at -49 mm. That change was not committed.

## Measured before and after

Both sides ran the swept-contact fixtures with `opt-level=3` on this desktop. "Before" is `cloth.rs` at 8c0e212b29bb1bb1b07ab2f43666d0f732b6595a, three runs; the commits between it and the base do not touch that file. "After" counts were the same in every run. Times are the range across the three runs on the tested commit.

| Fixture | Max pin lag, mm | Longest hold, substeps | Substep crossings left (with no sweep) | Rollback passes per substep, most | Slowest step, ms |
|---|---|---|---|---|---|
| Walk, before | 0 | 0 of 480 | 0 (0) | 0 | 2.1 / 2.6 / 3.7 |
| Walk, after | 0 | 0 of 480 | 0 (0) | 0 | 2.1 to 3.6 |
| Knee lift, before | 0 | 0 of 480 | 0 (40) | 2 | 3.6 / 3.8 / 6.6 |
| Knee lift, after | 0 | 0 of 480 | 0 (40) | 2 | 5.7 to 9.9 |
| Arm run, before | 157.4 | 11 of 868 | 0 (7,010) | 5 | 50.2 / 25.6 / 20.7 |
| Arm run, after | 50.0 | 8 of 868 | **5** (7,010) | 2 | 16.1 to 24.4 |
| Arm dodge, before | 53.4 | 273 of 480 | 0 (8,877) | 4 | 5.7 / 5.7 / 6.3 |
| Arm dodge, after | 50.0 | 8 of 480 | **27** (8,877) | 2 | 7.2 to 21.3 |

Per step, mean:

| Fixture | CCD calls | Free nodes put back | Pins put back |
|---|---|---|---|
| Knee lift, after | 7.8 | 0.03 | 0.00 |
| Arm run, before and after | 409.0 and 277.6 | 4.00 and 3.45 | 1.98 and 1.09 |
| Arm dodge, before and after | 483.5 and 330.0 | 10.35 and 9.91 | 5.76 and 5.37 |

Timing on this desktop varies widely with other load, and other Cargo jobs ran during these sessions. Treat the times as rough. The counts are what the test ceilings guard.

The first version of this change started every pin's path at its lagged position, which counted lag against a point short of the anchor mid-step. It left 37 arm-run and 4 arm-dodge crossings. Measuring against the anchor gives 5 and 27. With the face-box refresh after a carried node switched off, the counts were also 5 and 27.

## Callers checked

- `Cloth::substep` calls `sweep_layers`. The `secondary::` tests reach it through `Cloth::step`.
- `lift` calls `put_back_pair` when a rollback moves a node. Three pin tests exercise the pin bounds, one of them through `Cloth::step`.
- `reseed` clears the pin hold list and the previous anchors.
- `Cloth::step` reads the previous anchor of a pin that was held when the last step ended.

## Limitations

- **The bounds allow crossings.** The base cleared every substep crossing in these fixtures. This change leaves 5 in arm run and 27 in arm dodge.
- **Arm run is still over budget.** Its slowest step exceeded the 8.33 ms budget of a 120 Hz step in every run. Arm dodge measured 21.3 ms in one run and under budget in the other two; knee lift reached 9.9 ms in one run.
- A pin that reaches the hold bound returns to its anchor in one substep. The largest such return was 59.2 mm in arm run and 50.0 mm in arm dodge.
- A pin that was not held when a step ended starts the next one where the end-of-step contact passes left it, as before. The lag bound does not measure that displacement.
- Free nodes carried with a released pin have their speed zeroed. No check proves that they stay outside the body.
- The zero-crossing audit, and the counts above, cover solver substeps before `prepare_display` refits pins to anchors. They say nothing about the drawn mesh.
- No GPU run and no person played it.
