# Silk metal and caustic guards, outline normals and scalp regions

- Date: 2026-12-30 JST
- Tested commit: e9683980e832751bef8be3997e9881be6425871a
- Base: main at cb81c2a94aacb18838f6d4546389f07df63bfa20
- Host: Windows 11, debug build, CPU tests only. `CARGO_BUILD_JOBS=4`

- Rebase onto `24ee05c3`: all four Stream 14 Rust/shader files are byte-identical to tested `e9683980` (`silk::` 89/0, `motion_qa::` 28/0).
- Only `docs/ARCHITECTURE_MAP.md` was regenerated on `24ee05c3`. Cargo tests were not rerun.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -p elnath_client -- silk:: --test-threads=2` | 89 | 0 | 0 ignored, 1310 filtered out of the binary |
| `cargo test --locked -p elnath_client -- motion_qa:: --test-threads=2` | 28 | 0 | 0 ignored, 1371 filtered out of the binary |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders, 0 errors, 0 warnings | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | | |
| `git diff --check origin/main` | pass, exit 0 | | |

The first run of the new `exposed_vertices_are_counted_by_region` test failed
because its side vertices sat high enough to count as crown. Only the test data
changed, and the table above is from the commit with the corrected data.

## Callers checked

- `silk.wesl` metal lobe, mapped iris highlights and `hull_push_direction`: shader
  text assertions and CPU mirrors in `silk::tests`.
- `deduplicated_hull_normals`: called directly and through `bake_hull_normals` and
  `dress` in `silk::tests`.
- `Coverage::exposed_regions`: `Scalp::at_yaw` in `region_tests`, including its
  JSON form. `--qa-holdout` and `--motion-qa` serialize the same struct.
- `holdout.rs` changed by one line, the new field in a test fixture.

## Limitations

- No GPU run, capture or human playtest. The shader changes are not proven on a device.
- The CPU mirrors do not execute WGSL.
- The mapped iris highlight was already bounded for finite inputs, so its clamp is a
  guard and should not change the picture. The unmapped Aster caustic is unchanged.
- Outlines differ only where the cosine between a baked miter and its rest normal is
  below 0.25.
- Hull welding compares each normal with every distinct one at its point, so a mesh
  with very many distinct normals at one point bakes more slowly. No bake was timed.
- Host RAM and CPU use were not sampled.
