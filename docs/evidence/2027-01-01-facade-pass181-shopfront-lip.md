# Pass 181 #3 Victorian shopfront retaining lip

- Date 2027-01-01 JST
- Tested commit `67028eafafe6deadc958cd85adee41a6b2fb64da`
- Base `origin/main` at `ab6dcb30fcf63889f4fc4791e3ee009dd55cd97f`
- Windows 11 Pro, Ryzen 7 7800X3D, unoptimized CPU tests

## Callers and geometry

`scenery` uses `facade::blocks`. The CPU tests exercise `Facade::build` → `assemble` → `shopfronts` and the block builder. Each cottage gets one closed iron lip above the left riser panels. Its 24 × 30 mm section seats 2 mm into the timber, projects 28 mm and stops 40 mm inside each end. The seating test checks opposing directed edges, positive signed volume, outward CCW faces, vertex normals, hood and shutter clearance and overlap with the riser alone. The largest forge already uses 12,000 triangles. The base defines only Cottage and Forge.

## Mesh totals across 64 regions and 453 houses

Each cell shows before → after. Counts sum the individual facades before street block merging. The test reconstructs the near baseline by batching the same parts without the lip. It compares finish order per house and checks the 12,000-triangle ceiling. The far control filters out all shopfront trim and checks finish order, indices and packed vertex bytes against the built facade. The meshes use three vertices per triangle.

| Mesh | Houses | Triangles | Vertices | Batches |
| --- | ---: | ---: | ---: | ---: |
| Cottage near | 303 | 2,608,256 → 2,611,892 | 7,824,768 → 7,835,676 | 1,818 → 1,818 |
| Forge near | 150 | 1,779,604 → 1,779,604 | 5,338,812 → 5,338,812 | 1,050 → 1,050 |
| All near | 453 | 4,387,860 → 4,391,496 | 13,163,580 → 13,174,488 | 2,868 → 2,868 |
| Cottage far | 303 | 803,960 → 803,960 | 2,411,880 → 2,411,880 | 1,515 → 1,515 |
| Forge far | 150 | 514,344 → 514,344 | 1,543,032 → 1,543,032 | 900 → 900 |
| All far | 453 | 1,318,304 → 1,318,304 | 3,954,912 → 3,954,912 | 2,415 → 2,415 |

## Verification

All commands exited 0. Cargo tests used `CARGO_BUILD_JOBS=4`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_INCREMENTAL=0` and `RUST_TEST_NOCAPTURE=1`. The test harness output follows in full. Local checkout prefixes are omitted from tool paths.

```text
cargo fmt --all -- --check
(no output)

cargo test -p elnath_client --bin elnath_client facade -- --test-threads=2
running 46 tests
test facade::tests::a_blocked_shutter_gets_neither_pivot_nor_tongue ... ok
test facade::tests::a_lone_house_keeps_its_own_origin_and_mesh ... ok
test facade::tests::a_tongue_that_would_swing_into_something_below_the_pivot_is_skipped ... ok
test facade::tests::a_cell_edge_belongs_to_one_block_on_both_sides_of_zero ... ok
test facade::tests::boot_scrapers_stand_on_the_middle_tread_clear_of_the_walk ... ok
test facade::tests::chimney_mouths_sink_below_their_rims_and_face_outward ... ok
test facade::tests::cottage_retaining_lip_seats_in_the_left_riser_and_faces_outward ... ok
test facade::tests::door_threshold_sits_strictly_above_step_plinth_and_wall_fill_top ... ok
test facade::tests::doors_and_windows_have_positive_recessed_aperture_depth_and_stone_trim ... ok
453 houses, 170 merged away, near draws 2868 to 2012
test facade::tests::blocks_cover_every_settlement_once_within_a_cell ... ok
Cottage two false Stacks: near 7908 tris 6 batches, far 2304 tris 5 batches
Cottage two false Parapet: near 7620 tris 6 batches, far 2280 tris 5 batches
Cottage two false Returns: near 7724 tris 6 batches, far 2376 tris 5 batches
Forge two true Stacks: near 11896 tris 7 batches, far 3332 tris 6 batches
Forge two true Parapet: near 11908 tris 7 batches, far 3536 tris 6 batches
Forge two true Returns: near 12000 tris 7 batches, far 3632 tris 6 batches
Cottage two true Stacks: near 11380 tris 6 batches, far 3344 tris 5 batches
Cottage two true Parapet: near 11020 tris 6 batches, far 3320 tris 5 batches
Cottage two true Returns: near 11112 tris 6 batches, far 3416 tris 5 batches
test facade::tests::every_facade_profile_stays_in_budget ... ok
test facade::tests::exported_roof_and_porch_constants_are_consistent_with_geometry ... ok
test facade::tests::facade_hardware_stays_out_of_the_far_mesh ... ok
test facade::tests::every_distant_name_is_a_real_part ... ok
test facade::tests::facade_normals_are_unit_and_finite ... ok
test facade::tests::facade_overhangs_stay_bounded ... ok
test facade::tests::facade_is_deterministic_and_batched has been running for over 60 seconds
test facade::tests::facade_parts_are_watertight ... ok
test facade::tests::facade_profiles_keep_the_door_walls_and_shelter ... ok
test facade::tests::facade_sign_ends_draw_a_wire_fork_and_a_cut_recess ... ok
453 houses
Forge: near 7 entities 11752..=12000 tris, far 6 entities 3188..=3632 tris
Cottage: near 6 entities 7620..=11380 tris, far 5 entities 2280..=3416 tris
test facade::tests::facade_is_deterministic_and_batched ... ok
test facade::tests::facade_signs_share_a_closed_clear_lozenge ... ok
test facade::tests::facade_walls_match_the_collider ... ok
test facade::tests::forge_kickplate_fits_the_rail_and_localizes_wear_and_repair ... ok
test facade::tests::four_pixel_lenses_keep_eight_distinct_centres ... ok
Cottage, Forge [houses, near vertices before/after, near batches, far vertices, far batches]: [[303, 7824768, 7835676, 1818, 2411880, 1515], [150, 5338812, 5338812, 1050, 1543032, 900]]
test facade::tests::facade_sign_repairs_leave_the_far_mesh_and_batches_alone ... ok
test facade::tests::gablet_sills_slope_forward_over_a_drip_bead ... ok
test facade::tests::front_pane_rectangles_bound_the_actual_glass ... ok
150 forges, [vertices, batches] near before, near after, far: [[13152888, 2868], [13174488, 2868], [3954912, 2415]]
test facade::tests::kickplate_reuses_batches_and_preserves_far_bytes ... ok
test facade::tests::neighbours_in_one_cell_draw_once_per_finish_and_stay_put ... ok
test facade::tests::no_facade_part_floats ... ok
test facade::tests::no_stone_lies_coplanar_with_or_above_the_vault_light ... ok
cottages (low, tall), forges: [233, 70, 150]; unchanged entities, triangles and new UV pairs: [5283, 5709800, 460956]
test facade::tests::near_room_spans_preserve_both_batches_and_exclude_unrelated_glass ... ok
test facade::tests::only_forges_carry_one_shallow_mark_inside_a_lower_panel ... ok
test facade::tests::porches_stand_on_graded_ground ... ok
test facade::tests::only_forges_carry_one_vault_light_of_eight_lenses_clear_of_the_walk ... ok
test facade::tests::shutter_panels_stand_proud_of_their_leaf_in_the_near_mesh_only ... ok
1 px: mean drift 0.00044, rms ratio 0.422
1 px: temporal rms ratio 0.2312
2 px: mean drift 0.00740, rms ratio 0.104
4 px: mean drift 0.00603, rms ratio 0.112
test facade::tests::small_lenses_fall_back_to_a_patch_that_holds_still ... ok
{("Cottage", false): 233, ("Forge", true): 150, ("Cottage", true): 70}
test facade::tests::tall_walls_get_two_storeys_and_low_ones_an_attic ... ok
profiles across generated houses: {Returns: 145, Parapet: 172, Stacks: 136}
Forge far false 0/1: 94 lines differ
Forge far false 1/2: 39 lines differ
Forge far false 2/0: 24 lines differ
Forge far true 0/1: 96 lines differ
Forge far true 1/2: 39 lines differ
Forge far true 2/0: 24 lines differ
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
test facade::tests::three_facade_profiles_draw_distinct_skylines_near_and_far ... ok
test facade::tests::vault_lights_leave_the_far_mesh_and_the_batches_alone ... ok
test facade::tests::windows_keep_their_own_house_when_its_walls_join_a_block ... ok
test facade::tests::windows_open_into_lit_rooms ... ok
test masonry::tests::mirrored_wall_tints_average_the_facade_kit ... ok
test scenery::tests::both_facade_lods_share_room_mist_but_only_near_glass_has_a_tag ... ok
test street::tests::facade_profiles_keep_the_street_entity_and_light_caps ... ok
test facade::tests::shutter_tiebacks_latch_over_the_rail_and_swing_clear has been running for over 60 seconds
tiebacks fitted 2252, skipped 0
test facade::tests::shutter_tiebacks_latch_over_the_rail_and_swing_clear ... ok

test result: ok. 46 passed; 0 failed; 0 ignored; 0 measured; 1561 filtered out; finished in 265.73s

python -I -B tools/generate_architecture_map.py --check
docs\ARCHITECTURE_MAP.md is current

python -I -B tools/audit_privacy.py
privacy audit OK: 0 findings across tracked files.

git diff --check origin/main..HEAD
(no output)
```

No GPU capture, frame timing or human playtest. Simulation, replay and saves were untouched.
