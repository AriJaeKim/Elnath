# Keep the hair crest on the crown and measure it in motion

- Date: 2026-12-30 JST
- Implementation: 5efefa6bcb65c60e6b166b0bdd57fdee34940fbe
- Rebased onto main at f31544ede84639d7cc737737aadcf90433847c76
- Commit used for the earlier Cargo and hidden GPU runs: c340338b91e5e503aa734cff1fefa1b4c10caa34
- Prior base: main at 53a4ac8b7088ee1c3f192e7fa5c28bc28ea758fb
- Prior test environment: Windows 11 Home, Intel Core i7-11370H, NVIDIA GeForce RTX 3050 Ti Laptop GPU (Vulkan, driver 617.14), debug build, rustc 1.100.1

## What changed

- `silk.wesl`: On imported hair only, `root_sense` picks which end of `v` is the hair root and how far to trust it. Where it cannot, and on imported hair with no sheet, the ring fades in over a head-local crown envelope. `strand_read` now holds the UV direction math that `strand_tangent` and `root_sense` share. No texture, uniform or binding was added.
- `look.rs`, `render_qa.rs`: the `look` part pans the avatar's face in nine turns, with and without the avatar, and reports the share of avatar pixels that flash.

## Review fix for bundled hair

Review found that the new root end and crown envelope also applied to the
bundled Yura avatar (`silk.custom == 2`), changing the fade on its reversed
triangles. Both now apply to imported hair only (`silk.custom == 1`). Bundled
painted and Yura hair take the same ring visibility as on the base. The CPU
copy and `bundled_hair_keeps_its_prior_root_fade_on_reversed_triangles` cover
all three kinds.

| Command on the implementation commit | Result |
|---|---|
| `rustfmt --edition 2024 --check crates/elnath_client/src/look.rs` | pass (exit 0) |
| `python -I -B tools/audit_shaders.py --strict` | pass (0 errors, 0 warnings) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) |
| `git diff --check` against the base | pass (exit 0) |

Cargo was not run: CPU load was 99%, above the 95% guard. Compile, the new test
and the hidden GPU run are unverified for this commit. CI is pending.

## Prior commands and results

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client look:: -- --test-threads=2` | 13 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client silk:: -- --test-threads=2` | 84 | 0 | 0 |
| `cargo test --locked -p elnath_client --test render_qa -- --test-threads=2` | 0 | 0 | 4 (need a GPU and desktop) |
| `cargo test --locked -p elnath_client --test render_qa hidden_stills -- --ignored --test-threads=2 --nocapture` | 1 | 0 | 0 (3 filtered out) |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 0 errors) | 0 | 0 |
| `git diff --check origin/main HEAD` | pass (exit 0) | 0 | 0 |

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

## Prior hidden GPU result

This run predates the review fix, which changes how the bundled avatar is shaded.

`hidden_stills` on the bundled avatar (SHA-256 `0d3faa5c92b9d94343b98925779ac026b4d4bb2f9c892f5c4c76ccada086c7ea`), no failures:

| Measure | Value | Limit |
|---|---|---|
| `avatar_pan.frames` | 9 | none |
| `avatar_pan.pixels` | 713,309 | at least 2000 |
| `avatar_pan.sparkle_pct` | 0.0238 | none |
| `pan_sparkle_pct` (paving) | 0.0018 | at most 0.1 |

An earlier run of the same code, before a local variable was renamed, was inspected by eye. The first and last pan stills show the hair crest and crown, and the matching empty still shows only scenery.

## Callers checked

- `hair_ring` is called only by the hair branch of `fragment` in `silk.wesl`. The hidden run compiled and drew it in Hybrid. Endfield and ZZZ were not captured.
- `strand_tangent` is called by `strand_axis`. Its output is unchanged by the helper split, and the `silk::` mirror and property tests pass.
- `Look::AvatarPan` is planned by `look::plan`, driven by `render_qa::drive` and judged by `look::judge`. The hidden run used all three.

## Performance pass

- Every hair fragment now takes the UV and position derivatives in all three styles and measures the root distance from both ends of `v`. Before, only Hybrid took the strand derivatives.
- The `look` part shoots 55 stills instead of 37. Play is not affected by the extra stills.
- GPU frame time was not measured.

## Good coding practices pass

- One helper holds the UV direction math for both readers.
- The new measure returns nothing, and fails the run, on a missing sample. It never reads one as calm.

## Limitations

- The GPU runs were hidden. No person played the change or reviewed the hair in motion.
- `sparkle_pct` has no limit and no figure from the old shader to compare with. It covers every pixel the avatar paints, not the hair alone.
- Reversed, turned, tiled, collapsed and missing maps were checked only by CPU copies of the shader math at three pixel sizes. No external rig with such hair was captured.
- The pan turns the camera by 0.0015 rad per still with the clock held. It does not cover moving hair.
- CPU load read 100% at one check while an earlier build in this work was starting, above the 90% guard. Builds on the tested commit started at 26%.

- **Local Cargo & rebase verification:** Verified on exact Round 2 code `5efefa6bcb65c60e6b166b0bdd57fdee34940fbe` (byte-identical in `silk.wesl`, `look.rs`, `render_qa.rs`, and `tests/render_qa.rs` after rebase onto `d87c567de73a1af4a580038ad31365e77c98c462` at `27d9a953d67c462cdbf9c63775347d442fcd2632`): `cargo clippy -p elnath_client --bin elnath_client --tests -- -D warnings` exit 0, `cargo test -p elnath_client --bin elnath_client look::` 14 passed / 0 failed, `cargo test -p elnath_client --bin elnath_client silk::` 84 passed / 0 failed.
