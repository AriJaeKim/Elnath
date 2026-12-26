# Rollup PR #146: Living-World and Lookdev Hardening

- Date: 2026-12-26 JST
- Tested commit: `c13d09af060031a14ab5a58b64da7efbdbe0e69f` (Commit 1, the slanted-corner fix). Commit 2, which follows it, changes only this file. Counts from the two earlier commits, `8f81471258a773cbdef43370f64035f81acff089` (first review fixes) and `ad2774c48e3820db0327dd6bdb908c90fa8532d9` (the rollup before them), are kept as history and labelled so.
- Base: `origin/main` at `8a398853f44309799afb9c59da61819e1006fef1`
- Host: Windows x86_64, CPU-only debug/test profile (`-j 2`, headless, no GPU). Cargo commands ran one at a time with `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. The client suite used `RUST_TEST_THREADS=6`.

## Merged slices

Each branch was merged `--no-ff` in this order.

| Slice | Commit | Evidence |
|---|---|---|
| Hardening H1, simulation and server | `0aac6264826b7bc9e2378239e6d52196b296b00f` | [file](2026-12-26-harden-h1-post-144-sim-net.md) |
| Net N1 and N2, recovery and reconcile | `b56f0af1e76530493587d042f69b759e550a32e9` | [file](2026-12-26-net-n1-n2-recovery-and-reconcile.md) |
| Wire 3A, Skill Forge | `419cbee1b2a1faad8509ca2aaecc4b82311511d9` | [file](2026-12-26-wire-3a-skill-forge.md) |
| Wire P3-E, exposure and trails | `188ea75950ec49104c623cfefde9db89f5d9bd0e` | [file](2026-12-26-wire-p3e-exposure-and-trails.md) |
| Lookdev L1, Yura face, iris and blink | `1b58fe5187de24348fb13c483562c0e50e0f86db` | [file](2026-12-26-lookdev-l1-yura-face-iris-and-blink.md) |
| Lookdev L2, wet streets, lamps and water | `70ef2e9511865fe67be34b987c6cd06c552e1231` | [file](2026-12-26-lookdev-l2-wet-streets-lamps-water.md) |
| Camera, photo isolation and motion QA | `eae58b4e3a66a422f610ad8ca80ceb2078b68125` | [file](2026-12-26-camera-photo-isolation-and-motion-qa.md) |
| Locomotion Slice B, combat and foot IK | `1338c664e4609826f34abec8207d872b57f6655c` | [file](2026-12-26-locomotion-combat-ik-slice-b.md) |
| Secondary physics, several skins | `578fe6f82b4d5b52c066febdf181a4b2c7bf0d97` | [file](2026-12-26-secondary-physics-multi-skin-p1.md) |
| Performance Slice A, horizon and crossing | `6a13d8525fce48b9b4d19c3e0271d52d3416173d` | [file](2026-12-26-perf-slice-a-horizon-and-crossing.md) |
| UI Slice A, input owner | `3011eb9294656b75c9a056e924a6ee4bb0859478` | [file](2026-12-26-ui-slice-a-input-owner.md) |

## Integration changes

All of these are in `ad2774c48e3820db0327dd6bdb908c90fa8532d9`, after the slice reviews. A blind review of the rollup then reported the four findings under [Review fixes](#review-fixes).

1. **Trails (`trails.rs`):** left and right prints had swapped signs (+X is left). A print now tilts with the crown of a paved road.
2. **Exposure (`exposure.rs`):** the capture guard test sets midday and clear weather, so it no longer depends on the default weather.
3. **Face maps (`silk.rs`):** a material name with both side tokens uses the average of the two sides. The test pins the four iris sample coordinates.
4. **Wet streets (`masonry.wesl`, `masonry.rs`):** the ORM sheet is sampled once for every pixel. Wet mirror and lamp gleam use the authored occlusion only, and diffuse light keeps the combined screen-space term.
5. **Camera (`framing.rs`):** the eye stops 0.15 m before a wall instead of 0.10 m, which keeps the near plane out of it. A wall's padding fades in over 0.30 m, measured for each ray. Before this, stepping past 0.45 m from a wall could swing the boom between full reach and its nearest point. Height, shoulder and reach now arrive together when the editor closes.
6. **Feet (`locomotion.rs`):** only a swinging foot rises for a kerb ahead. A planted foot used to float before the kerb.
7. **Guard (`locomotion.rs`):** a partly raised guard keeps turning the same way when the actor passes behind it.
8. **Soft tissue (`secondary/soft_tissue.rs`, `secondary/render.rs`):** garments that share joints only through another garment now join in any order. The breathing deadband is smooth and covers every site.
9. **Skill Forge (`live/input_owner.rs`, `live/panels/forge.rs`):** the forge panel is part of the single input owner, so it closes for Studio, photo mode and other panels, and its keys cannot leak into them.
10. **Carry test (`live.rs`):** `hand_presets_restore_the_clip_and_leave_replay_unchanged` still expected the old flexed wrist. Locomotion Slice B extends the wrist on purpose, so the test now checks for extension.
11. **Region stream (`main.rs`):** `Horizon::remember` is called by path. The map generator could not follow the method form and listed `DistantRegionLod::from_bundle` as unreachable. Behaviour is the same.
12. **Technique swing check (`tests/techniques.rs`):** Skill Forge was written before wildlife reached `main`. In the merged tree a wild creature walked beside the measured swing. Debug builds check the footing of a walking body a second time (`glide.rs`), and that check allocates, so the zero-allocation assertion failed. The test now uses ground where no creature walks and asserts that. The limit is still zero.
13. **Indexes:** refreshed the architecture map, feature catalog, systems list, backlog, tool ruleset, two hashes in `assets/PROVENANCE.json` and the counts in `tools/test_audit_locales.py` (209 panel keys, 57 for the forge).

## Review fixes

The first three are in `8f81471258a773cbdef43370f64035f81acff089`. A second review of that commit found the slanted-corner jump, which item 5 fixes in Commit 1, `c13d09af060031a14ab5a58b64da7efbdbe0e69f`. Item 5 has not been reviewed yet.

1. **Camera corners (`framing.rs`):** a whisker takes hold over 0.12 m of sideways overlap with the padded wall. Before this, 2 mm of movement at a free corner cut the reach from 3.2 m to 0.85 m. The clamp of the center ray at the physical wall is unchanged.
2. **Technique test (`live/panels/forge.rs`):** the test runs the full pose pipeline and compares the arm's rotation with an idle copy of the same body, during the throw and after recovery.
3. **Eye sides (`silk.rs`):** a mesh name with both side tokens, such as `Eyes_L_R`, now resolves to both eyes and no longer takes one side from its primitive's name.
4. **This file:** corrected the note on the binary save layout and tied each count to its commit.
5. **Slanted corners (`framing.rs`):** the fanned and parallel segments of a whisker now count separately, each by how deep it runs inside the padded wall, up to 0.12 m. Before this, the bend between them could cross the side of the wall, and 1 mm of movement changed the reach by 3.08 m at 20 degrees. The clamp of the center ray at the physical wall is unchanged.

## Commands

### Commit 1, `c13d09af060031a14ab5a58b64da7efbdbe0e69f`

These ran on a clean checkout of exactly this commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- framing::` | 28 | 0 | 0 |
| every test of the same `elnath_client` test binary, run directly in parts | 949 | 0 | 6 `#[ignore]` |
| all test programs from `cargo test --locked -j 2 -p elnath_client --bins --tests --no-run`, run directly (includes the row above) | 952 | 0 | 21 `#[ignore]` |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

The 949 include the 28. The corner sweep covers 0, 15, 18, 20, 22, 25 and 30 degrees at `z = 0.7` m with a 4 m boom, in 1 mm steps past both corners. Its largest step is 0.0425 m, at 0 degrees. The same test on the code before this fix failed with a step of 3.078 m at 20 degrees. The other crates and the Python tests were not run again, because this commit changes only `framing.rs` and three documents.

### Historical: working-tree run before `8f81471258a773cbdef43370f64035f81acff089`

These ran on the uncommitted working tree that became `8f81471258a773cbdef43370f64035f81acff089`, not on a checkout of it. They do not describe Commit 1.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- framing:: panels::forge silk::` | 84 | 0 | 0 |
| every test of the same `elnath_client` test binary, run directly in four parts | 949 | 0 | 6 `#[ignore]` |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

The 949 include the 84. Four temporary mutations each made the matching new test fail: no `gait.combat.apply` (arm turn 0 rad), no overlap easing (3.2 m to 0.85 m in 1 mm), no easing of the slanted whisker segment (1.05 m to 4 m in 1 mm), and no `EyeSide::Both`. The other crates, the client's integration tests and the Python tests were not run again, because `8f814712` changes only three client source files and three documents.

### Historical: before the review fixes, `ad2774c48e3820db0327dd6bdb908c90fa8532d9`

The client, `test_textures.py` and 23 other Python counts here are working-tree runs from before `ad2774c4` was final, as the notes under the table explain. None of this table was run again on Commit 1.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net` (run in parts, see below) | 916 | 0 | 30 `#[ignore]` |
| part: `elnath_core` | 112 | 0 | 0 |
| part: `elnath_worldgen` | 71 | 0 | 3 |
| part: `elnath_sim` | 509 | 0 | 16 |
| part: `elnath_net` | 224 | 0 | 11 |
| `cargo test --locked -j 2 -p elnath_client --bins --tests` (historical working-tree run) | 951 | 0 | 21 `#[ignore]` |
| `python -I -B -m unittest discover -s tools -p <file>` for each of 24 `test_*.py` files (historical working-tree run, all but `test_architecture_map.py`) | 393 | 0 | 0 |
| `python -B -m unittest discover -s tools -p test_textures.py`, on a Python with Pillow (historical working-tree run) | 4 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The core, worldgen, sim and net tests were built once with `--no-run`. Their 76 test programs then ran three at a time with `RUST_TEST_THREADS=2`, and the four timing-sensitive ones (`sim_perf`, `net_perf`, `wan_load_stress`, `atlas_profile`) ran alone afterwards. `cargo test --doc` for the same crates passed and found no doc tests.

The client suite, `test_textures.py` and the 23 Python test files other than `test_architecture_map.py` ran on the working tree before `ad2774c4`, the previous form of this commit. It differs only in `crates/elnath_sim/tests/techniques.rs` and `docs/ARCHITECTURE_MAP.md`, which the client does not compile. Everything else in this table, including `test_architecture_map.py`, ran on `ad2774c48e3820db0327dd6bdb908c90fa8532d9`.

`tools/test_textures.py` needs Pillow, which `python -I` hides on this host, so it ran by itself without `-I`. CI skips that file.

## Callers checked

- `Backslash` → `panels::forge::input` → `QueuedIntent` → `live::sample` → `RegionIntent::UseTechnique` → `Fighter` startup → `secondary::solo` → `Gait::combat_tick` → `CombatPose`: `a_thrown_technique_moves_the_players_arm` presses the key and checks that the pose rises above 0.9, turns the arm more than 0.5 rad from an idle body and returns to it.
- `InputOwner::next` → `panels::{focus, plots, civics, forge}`, Studio and photo mode: `forge_opens_alone_and_keeps_its_keys_out_of_studio_and_photo`.
- `framing::boom` → `Director::gameplay_reach` and `main::follow`: `stepping_away_from_a_wall_never_jumps_the_boom` checks seven headings in 1 mm steps, and `boom_three_ray_whiskers_detect_lateral_wall_corners` slides past free corners in 1 mm steps, straight on and at 15, 18, 20, 22, 25 and 30 degrees.
- `EyeSide::from_name` → `dress` → `Portrait` → `paint_expression`: `a_combined_mesh_name_outranks_a_one_sided_primitive_name`.
- `sole_patch` → `locomotion::pose` (procedural stride and pinned IK): `a_planted_foot_stays_down_before_a_160mm_riser_while_the_swinging_foot_rises`, `walking_over_a_160mm_riser_lifts_each_ankle_continuously`.
- `CombatPose::guard_turn` → `locomotion::pose`: `a_partly_raised_guard_keeps_its_way_round_as_the_actor_turns_behind_it`.
- `soft_tissue::join_all`, `render::past_breath`: `palettes_join_through_a_chain_in_any_order`, `breathing_deadband_is_continuous_and_covers_every_site`.
- `main::stream` → `Horizon::remember` → `CachedTile::new` → `DistantRegionLod::from_bundle`: `horizon::tests` and `tools/test_architecture_map.py`.

## Performance and good coding practices

- **Performance:** walls that do not pool water take one extra texture sample for the ORM sheet. The camera checks each wall's distance for each ray, and its depth inside the padding for each segment that hits, with no allocation. The foot, guard and breath changes are a few arithmetic operations. Frame time and GPU cost: unknown, not measured.
- **Good coding practices:** clippy passes with warnings denied. The forge reuses the existing input owner instead of reading Studio state itself, and the simulation remains the only authority.

## Limitations

- CPU-only headless tests. No GPU run, hidden or visible, and nobody has played it. Shader changes have static checks only, so compilation on a GPU, wet-street appearance, face shading, garment clearance and camera comfort are unverified.
- A garment can fall up to 2 mm short of breathing skin at sites other than the chest, because only the chest capsule reserves that margin.
- The corner sweep covers one wall, one distance from it and seven headings. The boom limit still changes at once when the center ray meets the physical wall, for example past a corner within about 0.10 m of the padding. The outward spring smooths the release, and the inward clamp is immediate by design.
- Skill Forge does not yet apply trigger bonuses, footwork displacement, catalyst effects, combo and guard cancels, or post-stagger immunity.
- The new technique field changes the binary (postcard) layout of every fighter. JSON saves without a technique in flight are unchanged.
- A dedicated server refuses a solo save until an operator imports it with `elnath_server --import-solo --save <path>`.
- The live PostgreSQL tests need `ELNATH_DATABASE_URL` and did not run.
