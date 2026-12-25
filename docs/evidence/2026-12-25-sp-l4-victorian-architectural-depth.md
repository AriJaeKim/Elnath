# Silver Palace L4: Victorian Architectural Depth (`facade.rs`, `street.rs`, `scenery.rs`)

- Date: 2026-12-25 JST
- Tested commit: `d71b7a33d496be284269804d04f58b63086f74c0` (blind-review fix pass over `b2b547b8cf443b4e7f7ee66c4104a0a93765e0e0`)
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows (`secondary Windows 11 laptop`), 11th Gen Intel(R) Core(TM) i7-11370H @ 3.30GHz, NVIDIA GeForce RTX 3050 Ti Laptop GPU, unoptimized dev/test build (`CARGO_BUILD_JOBS=1`, `CARGO_PROFILE_DEV_DEBUG=0`)

## Summary of Changes

1. **Recessed Victorian Doors, Windows & Roof-Tile Overhang (`crates/elnath_client/src/facade.rs`)**
   - Cut an arched ground-floor portal opening (`DOOR_OPENING_HALF_M = 0.54`, `DOOR_OPENING_TOP_M = 2.04`, `DOOR_ARCH_RISE_M = 0.22`) into the front wall skin so the panelled Victorian timber door leaf, glazing fanlight, knob, and strap hinges sit strictly recessed (`DOOR_RECESS_M = 0.24 m`) behind the masonry wall face.
   - Added deep dressed-stone door jamb surrounds, projecting stone threshold sill (`DOOR_THRESHOLD_PROUD_M = 0.008 m` above `STEP_TOP_M` / `PLINTH_TOP_M` to prevent coplanar z-fighting with the portal wall fill, plinth top, and top step), spring-line impost blocks, 6 radial arch voussoirs, a proud central keystone tucked beneath `PORCH_HOOD_BASE_Y_M`, and paired timber porch hood corbel brackets.
   - Deepened masonry wall skin / window reveals (`WINDOW_RECESS_M = 0.40 m`), recessed perimeter timber sash frames and glazing bars (`WINDOW_SASH_Z_M = -0.14 m`), upgraded window sills to an extruded stepped drip-nose stone profile with under-corbels, added arched stone drip-lintel hood moulds, and shaped tapered keystones.
   - Recessed roof fascia/deck by `ROOF_EAVE_SLATE_OVERHANG_M = 0.045 m` and added crisp overhanging eave starter slate courses and gable verge coping (`ROOF_EAVE_SLATE_THICKNESS_M = 0.042 m`) strictly bounded within `EAVE_M = 0.625 m`.
   - Exported shared `pub(crate)` roof profile, porch hood, and recess constants (`ROOF_PROFILE_UPPER`, `ROOF_SLAB_RATIO`, `ROOF_EAVE_SLATE_OVERHANG_M`, `ROOF_EAVE_SLATE_THICKNESS_M`, `PORCH_HOOD_HALF_WIDTH_M`, `PORCH_HOOD_DEPTH_M`, `PORCH_HOOD_BASE_Y_M`, `PORCH_HOOD_EAVE_Y_M`, `PORCH_HOOD_PEAK_Y_M`, `WINDOW_RECESS_M`, `DOOR_RECESS_M`) plus `pub(crate) fn wall_height` for `atmosphere.rs` rollup import without duplication.

2. **Crowned Cobblestone Streets, Curbstones, Wrought-Iron Brackets & Plinth Grounding (`crates/elnath_client/src/street.rs`, `crates/elnath_client/src/scenery.rs`)**
   - Added presentation-only parabolic cobblestone street crown camber (`CROWN_CAMBER_M = 0.025 m`, `CROWN_TAPER_M = 0.8 m`, `crowned_road`, `crown_offset_m`) that smoothly eases to `0` at gutter edges, road ends, and every intersecting road or plaza mouth, with matching `Paving::crowned_slab` height parity (zero simulation/Rapier collision or replay/journal impact).
   - Added dressed bevelled stone curbstone edge framing (`CURB_WIDTH_M = 0.16 m`, `CURB_HEIGHT_M = 0.045 m`, below-grade grounding skirt `CURB_SKIRT_M = 0.06 m`) with 1D interval subtraction (`subtract_spans`, `append_curb_runs`) so curbstones never cross street intersections or plaza mouths, trimmed plaza Z-edge curb runs by `CURB_WIDTH_M` at both ends so corners butt cleanly without overlapping `0.16 m` squares or crossing bevels, registered every emitted curb span in `Paving` (`Paving::add_curbs`) so character soles and foot shadows meet the raised curb top, and batched all curbs into one `Finish::Stone` entity (`"street curbs"`) per settlement.
   - Added reusable watertight `iron_scroll` helper for Victorian wrought-iron S-scroll/C-scroll bracket silhouettes on street lamps, wall blade banners, and plaza/forge hanging lamp posts (`"lantern brackets"` batched into one `Finish::Iron` entity per settlement).
   - Deepened planter plinths below grade (`y <= -0.30 m`) and added one batched dressed-stone plinth grounding mesh (`"street plinths"`, `Finish::Stone`, descending `-0.35 m` below grade) around every street lamp and plaza/forge lamp post so slopes never open floating gaps.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- facade street scenery fitted_soles_and_shadows_meet_the_paving hanging_lanterns_clear_their_posts_walls_and_heads --test-threads=1` | 36 | 0 | 516 filtered out |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` (prior commit `b2b547b8`, no assets/deps changed since) | pass (exit 0; 42 assets, 884 crates, 0 errors) | 0 | 0 |

## Performance & Good Coding Practices Pass

- **Draw-call & geometry budgets (measured from unit tests across 64 generated seeds / 453 houses):**
  - Cottage facades: `6` near entities (`6120..=9376` tris, limit `12000`), `5` far entities (`1752..=2792` tris, `< near / 2`).
  - Forge facades: `7` near entities (`9496..=9640` tris, limit `12000`), `6` far entities (`2864..=3008` tris, `< near / 2`).
  - Street props: `Lamp` `500` tris (`2` entities), `Banner` `136` tris (`1` entity), `Planter` `1080` tris (`1` entity) — all well below `2000` tris/prop and `<= 120` in-view entity budget (`live::tests::stream_furnishes_the_streets_within_the_entity_budget` pass).
  - Settlement curbs, lamp plinths, and post lantern brackets each batch into `1` entity (`3` batched draw calls total per settlement).
- **Hot-path allocations & simulation parity:** Zero per-frame or 60 Hz simulation allocations added (`Paving::height` allocates nothing; all mesh generation runs once on region spawn). Strictly presentation-only; zero changes to `elnath_sim`, `elnath_core`, `Journal`, or physics collision.
- **Helper reuse:** `street::iron_scroll` is shared across `street.rs` (`lamp`, `banner`) and `scenery.rs` (`lantern_brackets_mesh`); `street::crown_offset_m` is shared between `crowned_road` mesh generation and `Paving::height`.

## Callers checked

- `scenery::spawn` / `scenery::furnish` -> `facade::Facade::build`, `street::dress`, `street::crowned_road`, `street::append_curb_runs`, `Paving::add_curbs`, `street::iron_scroll`: exercised via `live::tests::stream_furnishes_the_streets_within_the_entity_budget`, `scenery::tests::*` (including `curb_spans_register_in_paving_and_raise_feet_to_curb_top`), `street::tests::*` (including `plaza_curb_corners_butt_cleanly_without_overlapping`), and `facade::tests::door_threshold_sits_strictly_above_step_plinth_and_wall_fill_top`.
- `locomotion::pose` -> `scenery::Paving::height`: exercised via `locomotion::tests::fitted_soles_and_shadows_meet_the_paving`, `scenery::tests::crowned_paving_matches_road_crown_height_and_preserves_flat_slabs`, and `scenery::tests::curb_spans_register_in_paving_and_raise_feet_to_curb_top`.
- `atmosphere::lamp_sites` / hanging lanterns -> `facade::EAVE_M` & post clearance: exercised via `atmosphere::tests::hanging_lanterns_clear_their_posts_walls_and_heads` and `scenery::tests::plinth_grounding_and_lantern_brackets_are_watertight_grounded_and_clear_heads`.
- `street::tests::a_full_swing_misses_the_side_walls` -> `facade::Facade::build` side walls across 440 two-storey walls: passed (`0.130 m` clearance preserved).

## Limitations

- Hidden Vulkan GPU screenshot/render QA and human playtest were not run in this disjoint parallel slice (reserved for rollup verification after `atmosphere.rs` imports the exported roof/porch constants).
- Shared docs (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched per parallel-wave strict file disjointness; they will be updated and checked (`tools/generate_architecture_map.py --check`) during rollup merge.
