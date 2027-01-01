# Roofs, doors, oriels and balconies in wet paving

- Date: 2027-01-02 JST
- Tested commit: `40c46a3c3f3c8c1e212231b9f0881e06c619ece0`
- Base: `main` at `516fb7dba4186f203e238c487552d30ee9aace20`
- Host: Windows 11, unoptimized dev and test profiles, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

**Nobody has seen this change rendered.** No GPU run was made.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -p elnath_client --bin elnath_client masonry:: -- --test-threads=2` | 47 | 0 | 0 ignored, 1610 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client facade:: -- --test-threads=2` | 44 | 0 | 0 ignored, 1613 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders (exit 0) | 0 errors, 0 warnings | — |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B tools/audit_privacy.py` | 0 findings (exit 0) | — | — |
| `python -I -B tools/audit_provenance.py` | 899 crates, 62 assets (exit 0) | 0 errors | 1 inactive optional crate |
| `git diff --check 516fb7db..HEAD` | pass (exit 0) | — | — |

Clippy ran on the working tree just before the commit, with the same files. The other commands ran on the commit.

The shader audit does not compile WGSL. It passed a draft that used the reserved word `from` as a variable name. The mirror functions were therefore cut out of `masonry.wesl` and validated with `naga` in a scratch crate outside the repository: 13 functions and 28 constants are valid. The rest of `masonry.wesl` was not compiled.

## Callers checked

- `fragment` in `masonry.wesl` is the only shader caller of `facade_mirror`. The call and its `polish` gate are unchanged: `dry_paving_and_plaster_never_mirror_houses`, `mirrored_house_shader_matches_rust`.
- `masonry::soak` uploads `pack_wall_blockers`, which now puts the ridge height in `blocker_y.w`: `soak_populates_plaza_seam_and_wall_blockers_and_skips_steady_state`. The uniform keeps its 1648 bytes and offsets: `weathered_uniform_keeps_binding_and_field_offsets`.
- The lamp wall test reads the same rectangles and not the new value: `gaslamp_wall_blockers_eliminate_bleed_behind_walls_and_preserve_street_pools`.
- `facade::pieces` builds the same mesh from the constants it now shares. The 44 facade tests cover it.

## What the new tests compare

- `mirrored_parts_match_the_facade_mesh`: mirrored boxes against mesh bounds for 12 cottages and 6 forges.
- `mirrored_rail_covers_as_much_as_its_iron`: the rail hides 28 % of what is behind it. Sampling the real ironwork gave 0.2825.
- `mirrored_roof_follows_roof_y_and_leaves_no_gap_at_the_eave`: the prisms against `roof_y`, and a sweep of rays across the eave.
- `mirrored_oriel_takes_the_side_across_from_the_plain_window`: the bay's side, and no bay or balcony on low houses.
- `mirrored_balcony_hides_low_door_glass_and_its_rail_dims_the_rest`, `mirrored_door_and_lantern_light_the_front_at_night_only`.
- `a_nearer_house_hides_the_parts_of_the_one_behind`, `mirrored_houses_fade_smoothly_and_stay_finite`: occlusion, swapped house order, the 18 m fade, finite output and no heap allocation in the CPU copy.
- `mirrored_house_shader_matches_rust`: every size and color in the shader against the values from `facade.rs`, within 2e-6.

## Performance and code pass

- No new pass, texture, binding or uniform byte. Dry, rough and distant paving still skips the mirror.
- Each of up to 16 houses is searched once. Color, panes, rail, deck and lantern are worked out for the two nearest houses only. Each house in reach now also tests its roof and, if it has one, its oriel. **GPU time was not measured.**
- Part sizes are defined once in `facade.rs`. WGSL cannot import them, so the shader holds copies that the test above checks.

## Limitations

- The tests run a Rust copy of the shader math. A hidden GPU run and a human playtest are open.
- Porch hoods, chimneys, corbels, cornices and side windows are not mirrored. The hood would hide some of the wall above the door.
- The porch lantern shows only its light, so it is not mirrored by day.
- Street lamp posts are not mirrored. `Weathered` has no free slot for their positions. This is an open backlog line.
- Glazing bars, curtains and shutters do not cover the mirrored panes. The thickness of the balcony deck and of the roof edge is ignored.
- Two parts of one house meet at a hard color edge. Only the outline of the house is softened.
