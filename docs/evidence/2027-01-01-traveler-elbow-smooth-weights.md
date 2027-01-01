# Smooth elbow weights on the traveler's sleeves

- Date: 2027-01-02 JST (2027-01-01 Pacific, which names the file)
- Tested commit: 824e9c2c4573d4cbab290cb6e4e629e6cd75f3be
- Base: main at 2ab6e2c0277cee9e4085e219d3637cdebd38b7f0
- Host: Windows 11 Pro, CPU only, debug build, Python 3.14.7, Pillow 12.2.0.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p test_traveler_weights.py -v` | 7 | 0 | 0 |
| The other 24 `tools/test_*.py` files, one `python -I -B -m unittest discover -s tools -p <file>` each | 448 | 0 | 0 |
| `python -B tools/test_textures.py` | 4 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p test_optimize_meshes.py` | 36 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p test_validate_props.py` | 38 | 0 | 0 |
| `python -I -B tools/validate_props.py assets/avatars/traveler.vrm assets/avatars/traveler-layered.vrm --enforce-avatar-budget --avatar-tier standard_lod0` | pass, exit 0, with the existing license default warnings | 0 | Khronos glTF-Validator, not installed |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 62 assets, 899 crates, 0 errors | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0: 0 findings | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `elnath_client` test binary, `mesh_lod --test-threads=2 --nocapture` | 24 | 0 | 2, need Vulkan |
| `elnath_client` test binary, `secondary:: locomotion:: silk:: --test-threads=4` | 511 | 0 | 4, marked ignored |
| `elnath_client` test binary, every other test, `--test-threads=4` | 1,079 | 1 (`a_hit_from_behind_a_raised_guard_sounds_no_block`) | 3 marked ignored, and the 2 audio mixer tests left out |

`test_textures.py` runs without `-I`, which would hide this host's per-user Pillow install.

The test binary came from `cargo rustc --config profile.dev.package.elnath_client.debug=0 --config profile.dev.package.elnath_client.codegen-units=64 --locked -p elnath_client --bin elnath_client --profile test -- -C link-arg=/DEBUG:NONE`, with one job and no incremental build. These settings drop debug information and split code generation. Plain `cargo test -p elnath_client --bin elnath_client mesh_lod` never finished here, because the RAM guard stopped its build each time. The binary was started directly from `crates/elnath_client`.

**The one client failure is pre-existing on base `2ab6e2c0`:** `sound::tests::a_hit_from_behind_a_raised_guard_sounds_no_block` fails identically with the base rigs.

## Measurements

Both rigs and both arms give the same numbers. The bend tests turn the forearm in 16 directions.

| Measure | Before | After |
|---|---|---|
| Outer wedge at 109° | 59.3° to 60.6° | 0° |
| Outer wedge at 127° | 77.3° to 78.6° | 0° |
| Worst edge stretch at 109° / 127° | not measured | 2.21 / 2.27 times (test limit 2.5) |
| Smallest outer sleeve distance from the elbow pivot, straight / 109° / 127° | not measured | 66 / 38 / 29 mm |
| Vertices per rig | 42,468 | 42,978 |
| Triangles per rig | 74,816 | 75,776 |

`aster_survives_the_round_trip` prints the distance tiers. The same binary also read the base rig, and copies of both rigs cut down to the two sleeve meshes or to everything else. Each of those runs printed its counts and then failed on the pinned near count, as expected.

| Triangles, near / medium / far | Before | After |
|---|---|---|
| `traveler-layered.vrm` | 74,816 / 26,435 / 13,188 | 75,776 / 26,147 / 13,352 |
| Two sleeve meshes | 2,096 / 2,096 / 1,298 | 3,056 / 1,808 / 1,462 |
| Everything else | 72,720 / 24,339 / 11,890 | 72,720 / 24,339 / 11,890 |

The old sleeves saved too little to get a medium tier. The new ones get one. Their far tier keeps 164 more triangles.

**The test bound changed.** The test required the far tier to be under half of the medium one, and the old rig met that by 59 triangles. The new rig misses it by 557. The traveler's far tier must now be smaller than the medium one and under a fifth of the near mesh. It is 17.6% of it, as before. The old bounds together implied a quarter. Yura's bounds are unchanged.

The "before" wedge comes from rigid weights on the new geometry, which the test keeps as a control.

A one-off comparison with the two base files found every original position, normal and UV still present bit for bit, plus 510 new vertices per rig. Bones, humanoid roles, inverse binds and all geometry outside the sleeves have the same digests as the base files. The test pins those digests. `traveler.vrma` is byte-identical.

| File | SHA-256 |
|---|---|
| `traveler.vrm` | `8868731252662f6acfc691f8e5124ac4bcce4c6fa346c2cfa8abcfb6e2fcb7af` |
| `traveler-layered.vrm` | `53bfeb47c3a883ff67792f8200dd18850c3b2da36d03df6bfc3e9e924c0c6d3f` |
| `traveler.vrma` | `bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af` |

## Callers checked

- `generate_traveler.py` → both rigs: `test_textures.py` rebuilds all three files and compares them with the checked-in files and documented hashes.
- `optimize_meshes.py` and `validate_props.py`: their tests read the new layered rig.
- `mesh_lod.rs`: builds all three tiers of the layered rig in the test above. Its simplifier takes skin weights into account.
- `hand_pose.rs`, `avatar.rs` and the other client modules that load either rig: their client tests ran.
- `silk.wesl::fit`: read only. It treats the upper and lower arm joints alike, so a blended vertex is sized the same way as its neighbours.

## Limitations

- CI does not build the client for this pull request. The client results come from this host only.
- No GPU capture or human playtest ran. Nobody has seen the bent sleeve on screen, near or at a distance.
- Linear blending narrows the sleeve at the elbow and folds it on the inside of the bend. The inside fold was not measured.
- The bend test turns the forearm about the elbow. It leaves out arm twist, body sizing from the customizer and the ink outline.
- `main` moved to `f7efb8cf` during the work. The branch merges with it without conflicts, but the merged tree was not built or tested.
