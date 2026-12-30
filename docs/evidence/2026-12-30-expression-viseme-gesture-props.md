# Saccade rolls leave idle blinks alone, vowel input loses its DC offset, bow arms scale and the hammer handle is seated

- Date: 2026-12-30 JST
- Tested commit: dc9bc87b5978cb9bd5746ac085c1cb8aacc139f3
- Base: main at 464021418f831b127c6b37e7364b5d750c11eb53
- Host: Windows 11 (26300), 11th Gen Intel Core i7-11370H, debug, `CARGO_BUILD_JOBS=2`, no GPU run

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | | |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | | |
| `cargo test --locked -p elnath_client -- expression:: --test-threads=2` | 32 | 0 | 0 |
| `cargo test --locked -p elnath_client -- viseme:: --test-threads=2` | 15 | 0 | 0 |
| `cargo test --locked -p elnath_client -- ajian_gestures:: --test-threads=2` | 16 | 0 | 1 ignored by its own attribute |
| `cargo test --locked -p elnath_client -- carried_props --test-threads=2` | 11 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | | |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | | |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | | |
| `git diff --check origin/main` | pass (exit 0) | | |

## Callers checked

- `Performance::advance` in `expression.rs` calls `check_saccade_blink`, then the idle blink. Covered by the `expression::` tests.
- `viseme::syllable` (dialogue lip sync, from `expression.rs` and `dialogue.rs`) and `viseme::spectrum` (from `voice.rs`). Covered by the `viseme::` tests; the `dialogue.rs` and `voice.rs` tests were not selected by these filters.
- The bow pose, played by `gesture_track.rs` under `locomotion.rs`. Covered by the `ajian_gestures::` tests; `gesture_track` tests were not selected by these filters.
- The `smith's hammer` entry in `carried_props.rs`. Covered by the `carried_props` tests.

## Behavior change

- Bow arm travel now follows the bow amount. The default greeting bow (amount 0.75) moves the arms three quarters of the way to the full formal pose, so the hands sit about 0.132 m either side of center. The bound in `the_bow_hinges_at_the_hips_and_the_offer_is_level` was raised from 0.13 m to 0.135 m.

## Limitations

- No GPU run, capture or human playtest. Blink rhythm, lip timing on real speech, the bow and the hammer have not been looked at.
- Only the four test filters above ran, not the whole `elnath_client` suite or other crates.
- Earlier attempts did not count: one hit the background time limit while compiling, and three test filters failed to compile with Windows error 1455 (paging file too small) while other builds ran on the host. All commands were rerun on the tested commit.

Rebased onto `d0c88986`. Only the index docs were merged and `ARCHITECTURE_MAP.md` regenerated.
All five Rust files are byte-identical to tested `dc9bc87b` (`expression::` 32/0, `viseme::` 15/0, `ajian_gestures::` 16/0/1, `carried_props` 11/0). Rust tests were not rerun.
