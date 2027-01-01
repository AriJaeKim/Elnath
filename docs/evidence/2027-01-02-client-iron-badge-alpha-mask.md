# Finish the shop badge in iron without a new entity

- Date: 2027-01-02 JST
- Tested commit: cf3303a865bf3d33f48bf2b899ecc58f73ae8ec6
- Base: `main` at ba62cadf19056531ecc59f5a023688de6f1ea71c
- Host: Windows 11, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, rustc 1.101.0. The smoke run used an RTX 2080 Ti on Vulkan

## What the tests cover

| Requirement | Test |
|---|---|
| Only `Brush::iron_triangle` writes alpha 0. It leaves color, normal and position alone | `garden::tests::only_the_iron_writer_clears_vertex_alpha` |
| The badge has 228 iron vertices at alpha 0 and 48 field vertices at alpha 1. The cloth stays at 1. The banner is one plaster part | `street::tests::the_badge_relief_adds_no_entity_to_the_banner` |
| Lamps, planters and all near and far facades in 64 test regions have alpha 1 | `street::tests::only_the_badge_is_masked_as_iron` |
| The 16-lot town keeps 7 lamps, 3 banners and planters at 4 doors. Each of the 37 nine-lot towns keeps its own lamp and banner counts and 9 planter pairs. House and prop entities stay within 120 | `street::tests::street_props_keep_routes_clear` |
| In the running 16-lot scene, only the 3 banner meshes carry the mask. They use the plaster texture | `live::tests::stream_furnishes_the_streets_within_the_entity_budget` |
| The shader holds the mask once. Its numbers match `Stuff::Iron.material()`, and rain reads the local `porosity` | `masonry::tests::iron_mask_draws_the_iron_material_inside_another_finish` |

`street::dress` has no edits. The nine-lot counts were recorded with the mask in place and pinned from that output, not compared with a run of the base.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -p elnath_client --bin elnath_client street:: -- --test-threads=2` | 13 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client masonry:: -- --test-threads=2` | 48 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client garden:: -- --test-threads=2` | 30 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client shaders:: -- --test-threads=2` | 6 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client stream_furnishes_the_streets_within_the_entity_budget -- --test-threads=2` | 1 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=6` | 1,654 | 0 | 12 ignored |
| `cargo run --locked -p elnath_client -- --smoke target/smoke` | pass, exit 0 | | |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/test_architecture_map.py` | 12 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | | |
| `git diff --check` against the base | pass, exit 0 | | |

## Callers checked

- `scenery::furnish` → `street::dress` → `PropKind::model` → `medallion` → `Brush::iron_triangle`. `medallion` is its only caller outside tests.
- `Brush::triangle` and `Brush::surface` keep alpha 1 for every other caller.
- Every `Masonry` mesh runs the new branch. Those at alpha 1 skip it and use the same expressions as before.

## Gates

- **Performance:** no new entity, draw, texture, uniform or system. The stone fragment gains one comparison. No frame time was measured.
- **Good coding practices:** no new dependency. One private helper writes every solid-color triangle. There are no changes to `elnath_sim`, the journal, saves or replay.

## Limitations

- Nobody has seen the iron on screen. The smoke run was hidden. It shows that the shader compiles and ordinary stone draws, but no banner is in its frame.
- The dark iron may have little contrast with the dark field at street distance.
- The badge is not identical to a separate iron part. Bevy applies the plaster sheet's occlusion to ambient light before the mask runs, and the badge still casts a shadow with its banner.
- No person played this build. Integration tests were linted, not run. Other crates were not tested.
