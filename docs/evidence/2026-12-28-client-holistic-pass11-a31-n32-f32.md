# Gilded window leaf, iron sign badge and badge readability (A31, N32, F32)

- Date: 2026-12-28 JST
- Tested commit: 1326f3ee61f390d068bf00d64d56574884e07b79
- Base: `main` at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Pro, Ryzen 7 7800X3D, debug, one build job and one test thread
- Result: **one client test fails and needs a rollup edit in `live.rs`**, see below

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client room:: -- --test-threads=1` | 9 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client street:: -- --test-threads=1` | 10 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client look:: -- --test-threads=1` | 8 | 0 | 0 |
| Whole client test binary, `live::` | 141 | **1** | 1 ignored timing profile |
| Whole client test binary, `--skip live::` | 1029 | 0 | 8 ignored: 5 timing profiles or benchmarks, 2 need Vulkan and the bundled VRM, 1 needs an audio output |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass, exit 0 | 0 | 0 |

The `street::` and `look::` runs also had `--nocapture`. The two halves of the client binary ran at the same time and cover all 1,180 tests without overlap.

Before the commit, the functions of `room.wesl` up to `fragment`, with a stand-in for the fog binding, passed the parser and validator of `naga` 30.0.2, the locked version. `fragment` itself is unchanged and was not in that check.

## The failing test

`live::tests::stream_furnishes_the_streets_within_the_entity_budget` stops at `live.rs:3924`. It expects lamps to be the only props without a shadow. `Finishes::wear` gives every `Iron` part `NotShadowCaster`, and the badge is now `Iron`. `live.rs` belongs to another slice, so it is unchanged here. The rollup can replace that line in the loop with a count after it:

```rust
let unshadowed = spawned.iter().filter(|(_, _, _, unshadowed, _)| *unshadowed).count();
// Lamps are all iron and glass. A banner's badge is iron, its cloth is not.
assert_eq!(unshadowed, match kind {
    PropKind::Lamp => spawned.len(),
    PropKind::Banner => placed.len(),
    PropKind::Planter => 0,
});
```

This replacement has not been compiled or run. The assertions after line 3924 have not run on this commit either.

## Entity budget

A two-entity banner, the limit of 120 and every old prop do not fit together. The 16-lot town already used 99 + 21 = 120, and its three badges need three more. Every sign keeps its site. The lamps and planters placed last give way, and nothing moves.

| Lots | Towns | Towns that lose props | Lamps lost | Most lamps lost in one town | Planter pairs lost |
|---|---|---|---|---|---|
| 4 | 26 | 0 | 0 | 0 | 0 |
| 9 | 37 | 14 | 29 | 5 | 1 |
| 16 | 1 | 1 | 1 | 1 | 1 |

The 16-lot town goes from 7 lamps, 3 banners and 4 planter pairs to 6, 3 and 3. The highest total is 120.

## Callers checked

- `leaf_mask` in `room.wesl`, called by `through_glass` for each pane of a near house: CPU copies in `room.rs` check that the art reads forwards from the street and reversed from indoors, that it stays on the pane while the rear hit moves with the eye, and that 63 zero-mask cases are bit-identical. They also check full fade, and that gold is dimmer than the reflected noon sky and black without light. `the_shader_uses_the_tested_leaf` holds the constants and key lines to the shader text.
- `Facade::build`: `the_leaf_lies_on_a_real_pane_in_every_town` finds the whole leaf on front glass for all 453 houses in the test worlds.
- `dress`, called by the world stream: `street_props_keep_routes_clear` covers 64 seeds, compares each town with its old sites and holds the 120 limit.
- `PropKind::model`: `the_badge_is_warm_iron_on_plaster_cloth` checks both finishes and the warm tint. The existing model test holds closed volumes, 2,000 triangles and one entity per finish.
- `read_badge`, called by `badge_report` in `judge` for the look report (`shop_badge`): 36 views, 2 sides by 6 angles by 3 distances. Gap and thinnest edge shrink with every step in angle, none reads mirrored, and 14 fall below 2 px. A mirrored badge is caught. Behind, clipped, off-frame, edge-on and occluded each have a case.

## Limitations

- No GPU run, hidden or visible, and no person looked at it. GPU captures wait for the Wave 3 rollup. The whole of `room.wesl` has not been compiled by the engine on this commit.
- The gap shrinks with distance at 0 to 60 degrees only. At 75 and 80 degrees a nearer eye looks up more steeply at the badge, and the gap can be smaller at 4 m than at 8 m.
- The readability metric is geometry. It ignores light, fog and antialiasing. The report passes no blockers, so only the unit test exercises occlusion. No row fails the look report.
- The leaf is on every house with a right-hand ground-floor window, not on shops alone, because the shader has no shop flag.
- The leaf finds its window with the same formula as `facade::window_x`. A change there fails the pane test.
- The badge casts no shadow. The bracket and cloth still do.
- GPU and CPU frame time were not measured. The leaf adds no draw call or texture read. Each badge adds one entity. Allocations were not measured, but no per-frame Rust code changed.
- `elnath_sim` and `elnath_net` tests were not run. Neither crate changed, and Protocol 13 and the save format are unchanged.
- The feature catalog, systems list and backlog are left for the rollup.
