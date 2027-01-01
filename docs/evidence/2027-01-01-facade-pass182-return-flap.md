# Pass 182 #1 closed shopfront return flap

- Date 2027-01-01 JST
- Tested commit `80ab932fd6095926dbab5cb073c91b1391a6e76f`
- Base `origin/main` at `fe8091d0f3d1f851b9262229119382883c6bf45a`
- Windows 11 Pro, unoptimized CPU tests

## Callers and geometry

`scenery` uses `facade::blocks`. The CPU tests exercise `Facade::build` → `assemble` → `shopfronts` → `return_flap` and the block builder. Each cottage gets two closed iron solids on the outer riser panel of the right bay.

| Solid | Size | Seat | Proud of the panel |
| --- | --- | --- | ---: |
| Plate | 260 × 84 × 6 mm | 1 mm into the panel face | 5 mm |
| Hinge bar | 232 × 12 × 6 mm | 1 mm into the plate face | 10 mm |

The plate sits centred on the panel, 108 mm from its top and bottom edges. The bar lies 14 mm inside each end of the plate and 4 mm below its top. The seating test covers all 303 cottages. It checks opposing directed edges, positive signed volume, outward CCW faces, vertex normals, exact sizes and offsets, and clearance from the riser's front face. The Pass 181 retaining lip is on the left bay. No triangle of any other part, the lip included, has bounds that enter either solid's box. The builder skips panels under 300 mm wide, but every test cottage qualifies. Forges get no flap, because the largest already uses 12,000 triangles.

## Mesh totals across 64 regions and 453 houses

Each cell shows before → after. Counts sum the individual facades before street block merging. The test builds the near baseline by batching the same parts without the flap, and compares finish order per house. The far control filters out the shopfront trim and the flap, then compares finish order, indices and packed vertex bytes with the built facade. The meshes use three vertices per triangle.

| Mesh | Houses | Triangles | Vertices | Batches |
| --- | ---: | ---: | ---: | ---: |
| Cottage near | 303 | 2,611,892 → 2,619,164 | 7,835,676 → 7,857,492 | 1,818 → 1,818 |
| Forge near | 150 | 1,779,604 → 1,779,604 | 5,338,812 → 5,338,812 | 1,050 → 1,050 |
| All near | 453 | 4,391,496 → 4,398,768 | 13,174,488 → 13,196,304 | 2,868 → 2,868 |
| Cottage far | 303 | 803,960 → 803,960 | 2,411,880 → 2,411,880 | 1,515 → 1,515 |
| Forge far | 150 | 514,344 → 514,344 | 1,543,032 → 1,543,032 | 900 → 900 |
| All far | 453 | 1,318,304 → 1,318,304 | 3,954,912 → 3,954,912 | 2,415 → 2,415 |

## Verification

The commands below exited 0 unless noted. Cargo used `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. Tests also used `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_NOCAPTURE=1`.

- The requested `cargo test -p elnath_client --lib facade -- --test-threads=2` exits 101, because `elnath_client` has no library target. The facade tests live in the binary target, so they ran with `--bin elnath_client`.
- The `facade` filter lists 47 tests. They ran as three concurrent groups at two threads each. The groups were compared with the full list, with nothing missing or repeated. All 47 passed.
- The first clippy and test builds stopped on an `sccache` socket error (`os error 10048`) while compiling third-party crates.
- The first complete clippy run, on an earlier local version of this commit, rejected four constant-size `chunks_exact` calls in client tests. One was new. Three were already on `main`, where CI runs clippy on the headless crates only. All four now use `as_chunks`, and the `carried_props` tests were rerun because two of the calls are there. Every result below is from the tested commit.

```text
cargo test --locked -p elnath_client --lib facade -- --test-threads=2   (exit 101)
error: no library targets found in package `elnath_client`

cargo fmt --all -- --check
(no output)

cargo clippy --locked -p elnath_client --all-targets -- -D warnings
Finished `dev` profile [unoptimized + debuginfo] target(s) in 26.11s

python -I -B tools/generate_architecture_map.py --check
docs\ARCHITECTURE_MAP.md is current

python -I -B tools/audit_privacy.py
privacy audit OK: 0 findings across tracked files.

git diff --check origin/main..HEAD
(no output)

cargo test --locked -p elnath_client --bin elnath_client carried_props -- --test-threads=2
running 13 tests
test locomotion::carried_props::tests::bundle_requires_two_successful_solves_on_this_frame ... ok
test locomotion::carried_props::tests::bundle_rests_across_both_upturned_palms_and_restores_the_clip ... ok
Yura peak per tick: 8.60 deg, 0.0338 m
Aster peak per tick: 8.51 deg, 0.0396 m
test locomotion::carried_props::tests::bundle_pickup_interruption_resume_and_release_are_continuous ... ok
test locomotion::carried_props::tests::only_the_tool_survives_loss_of_the_left_wrist ... ok
test locomotion::carried_props::tests::sockets_match_an_independent_rotated_parent_and_flexed_wrist_within_point_one_mm ... ok
test locomotion::carried_props::tests::connected_owner_confirmations_ignore_duplicates_rejections_and_orders ... ok
test locomotion::carried_props::tests::startup_keeps_one_closed_vertex_painted_mesh_per_grip ... ok
test locomotion::carried_props::tests::tea_claims_the_hands_even_between_fixed_ticks ... ok
test locomotion::carried_props::tests::the_hammer_handle_is_seated_in_its_fittings ... ok
test locomotion::carried_props::tests::walking_out_of_a_wave_hides_both_props_until_the_arm_is_free ... ok
10,000 warmed steps: 742.2342ms
test locomotion::carried_props::tests::warmed_pose_ik_and_attachment_allocate_nothing_and_keep_two_roots ... ok
test tea::tests::carried_props_cup_packs_the_lower_handle_without_moving_the_grip ... ok
test locomotion::carried_props::tests::solo_gather_and_craft_change_only_presentation ... ok

test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 1595 filtered out; finished in 13.47s

cargo test --locked -p elnath_client --bin elnath_client facade -- --list
47 tests

cargo test --locked -p elnath_client --bin elnath_client -- --exact <group names> --test-threads=2
group 1
running 16 tests
test facade::tests::a_blocked_shutter_gets_neither_pivot_nor_tongue ... ok
test facade::tests::a_tongue_that_would_swing_into_something_below_the_pivot_is_skipped ... ok
test facade::tests::door_threshold_sits_strictly_above_step_plinth_and_wall_fill_top ... ok
Forge two true Stacks: near 11896 tris 7 batches, far 3332 tris 6 batches
Forge two true Parapet: near 11908 tris 7 batches, far 3536 tris 6 batches
Forge two true Returns: near 12000 tris 7 batches, far 3632 tris 6 batches
Cottage two false Stacks: near 7932 tris 6 batches, far 2304 tris 5 batches
Cottage two false Parapet: near 7644 tris 6 batches, far 2280 tris 5 batches
Cottage two false Returns: near 7748 tris 6 batches, far 2376 tris 5 batches
Cottage two true Stacks: near 11404 tris 6 batches, far 3344 tris 5 batches
test facade::tests::chimney_mouths_sink_below_their_rims_and_face_outward ... ok
Cottage two true Parapet: near 11044 tris 6 batches, far 3320 tris 5 batches
Cottage two true Returns: near 11136 tris 6 batches, far 3416 tris 5 batches
test facade::tests::every_facade_profile_stays_in_budget ... ok
test facade::tests::facade_normals_are_unit_and_finite ... ok
test facade::tests::facade_profiles_keep_the_door_walls_and_shelter ... ok
test facade::tests::facade_walls_match_the_collider ... ok
test facade::tests::front_pane_rectangles_bound_the_actual_glass ... ok
test facade::tests::facade_is_deterministic_and_batched has been running for over 60 seconds
453 houses
Forge: near 7 entities 11752..=12000 tris, far 6 entities 3188..=3632 tris
Cottage: near 6 entities 7644..=11404 tris, far 5 entities 2280..=3416 tris
test facade::tests::facade_is_deterministic_and_batched ... ok
cottages (low, tall), forges: [233, 70, 150]; unchanged entities, triangles and new UV pairs: [5283, 5717072, 460956]
test facade::tests::near_room_spans_preserve_both_batches_and_exclude_unrelated_glass ... ok
test facade::tests::porches_stand_on_graded_ground ... ok
test facade::tests::no_stone_lies_coplanar_with_or_above_the_vault_light ... ok
test facade::tests::windows_keep_their_own_house_when_its_walls_join_a_block ... ok
test scenery::tests::both_facade_lods_share_room_mist_but_only_near_glass_has_a_tag ... ok
{("Cottage", false): 233, ("Forge", true): 150, ("Cottage", true): 70}
test facade::tests::tall_walls_get_two_storeys_and_low_ones_an_attic ... ok

test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 1592 filtered out; finished in 102.04s

group 2
running 16 tests
test facade::tests::a_cell_edge_belongs_to_one_block_on_both_sides_of_zero ... ok
test facade::tests::cottage_retaining_lip_seats_in_the_left_riser_and_faces_outward ... ok
test facade::tests::doors_and_windows_have_positive_recessed_aperture_depth_and_stone_trim ... ok
test facade::tests::exported_roof_and_porch_constants_are_consistent_with_geometry ... ok
test facade::tests::facade_overhangs_stay_bounded ... ok
test facade::tests::facade_sign_ends_draw_a_wire_fork_and_a_cut_recess ... ok
453 houses, 170 merged away, near draws 2868 to 2012
test facade::tests::blocks_cover_every_settlement_once_within_a_cell ... ok
test facade::tests::forge_kickplate_fits_the_rail_and_localizes_wear_and_repair ... ok
test facade::tests::gablet_sills_slope_forward_over_a_drip_bead ... ok
test facade::tests::neighbours_in_one_cell_draw_once_per_finish_and_stay_put ... ok
test facade::tests::only_forges_carry_one_shallow_mark_inside_a_lower_panel ... ok
Cottage, Forge [houses, near vertices before/after, near batches, far vertices, far batches]: [[303, 7835676, 7857492, 1818, 2411880, 1515], [150, 5338812, 5338812, 1050, 1543032, 900]]
test facade::tests::facade_sign_repairs_leave_the_far_mesh_and_batches_alone ... ok
profiles across generated houses: {Returns: 145, Parapet: 172, Stacks: 136}
Cottage far false 0/1: 115 lines differ
Cottage far false 1/2: 52 lines differ
Cottage far false 2/0: 45 lines differ
Cottage far true 0/1: 115 lines differ
Cottage far true 1/2: 52 lines differ
Cottage far true 2/0: 47 lines differ
Cottage far false 0/1: 115 lines differ
Cottage far false 1/2: 52 lines differ
Cottage far false 2/0: 45 lines differ
Cottage far true 0/1: 115 lines differ
Cottage far true 1/2: 52 lines differ
Cottage far true 2/0: 47 lines differ
Forge far false 0/1: 94 lines differ
Forge far false 1/2: 39 lines differ
Forge far false 2/0: 24 lines differ
Forge far true 0/1: 96 lines differ
Forge far true 1/2: 39 lines differ
Forge far true 2/0: 24 lines differ
test facade::tests::three_facade_profiles_draw_distinct_skylines_near_and_far ... ok
test facade::tests::shutter_panels_stand_proud_of_their_leaf_in_the_near_mesh_only ... ok
test street::tests::facade_profiles_keep_the_street_entity_and_light_caps ... ok
test facade::tests::windows_open_into_lit_rooms ... ok

test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 1592 filtered out; finished in 66.50s

group 3
running 15 tests
test facade::tests::a_lone_house_keeps_its_own_origin_and_mesh ... ok
test facade::tests::boot_scrapers_stand_on_the_middle_tread_clear_of_the_walk ... ok
test facade::tests::cottage_return_flap_seats_in_the_right_outer_panel_and_stays_clear ... ok
test facade::tests::facade_hardware_stays_out_of_the_far_mesh ... ok
test facade::tests::every_distant_name_is_a_real_part ... ok
test facade::tests::facade_signs_share_a_closed_clear_lozenge ... ok
test facade::tests::four_pixel_lenses_keep_eight_distinct_centres ... ok
test facade::tests::facade_parts_are_watertight ... ok
test facade::tests::no_facade_part_floats ... ok
150 forges, [vertices, batches] near before, near after, far: [[13174704, 2868], [13196304, 2868], [3954912, 2415]]
test facade::tests::kickplate_reuses_batches_and_preserves_far_bytes ... ok
test facade::tests::only_forges_carry_one_vault_light_of_eight_lenses_clear_of_the_walk ... ok
1 px: mean drift 0.00044, rms ratio 0.422
1 px: temporal rms ratio 0.2312
2 px: mean drift 0.00740, rms ratio 0.104
4 px: mean drift 0.00603, rms ratio 0.112
test facade::tests::small_lenses_fall_back_to_a_patch_that_holds_still ... ok
test facade::tests::vault_lights_leave_the_far_mesh_and_the_batches_alone ... ok
test masonry::tests::mirrored_wall_tints_average_the_facade_kit ... ok
test facade::tests::shutter_tiebacks_latch_over_the_rail_and_swing_clear has been running for over 60 seconds
tiebacks fitted 2252, skipped 0
test facade::tests::shutter_tiebacks_latch_over_the_rail_and_swing_clear ... ok

test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 1593 filtered out; finished in 134.83s
```

No GPU capture, frame timing, reader trial or human playtest. Hinge readability at 2 m and 4 m is unknown. The full workspace suite was not run locally. Simulation, replay and saves were untouched.
