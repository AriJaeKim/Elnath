# Engine Stream 9: forearm roll split and water glitter

- Date: 2026-12-30 JST
- Tested commit: 4e0e18ad545216d204cf9c7435d12eebedf88f4a
- Base: main at 235cab613699aa9b68bd5a067a2d27862bae598c
- Host: Windows 11, debug, CPU only

Work started on `d87c567de73a1af4a580038ad31365e77c98c462`. `main` advanced during the work and conflicted in `docs/BACKLOG.md` and the generated architecture map, so the change was rebased and every command below was rerun on the tested commit.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client secondary::corrective:: -- --test-threads=2` | 8 | 0 | 0 ignored (1367 filtered out) |
| `cargo test -p elnath_client --bin elnath_client water:: -- --test-threads=2` | 26 | 0 | 0 ignored (1349 filtered out) |
| `python -I -B tools/audit_shaders.py --strict` | pass: 15 shaders, 4061 lines, 25 bindings, 26 guards, 0 errors, 0 warnings (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | current (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 0 findings (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass: 60 assets, 898 crates, 0 errors (exit 0) | 0 | 0 |
| `git diff --check origin/main` | pass (exit 0) | 0 | 0 |

The builds ran with `CARGO_BUILD_JOBS=4`.

## Callers checked

- `secondary/corrective.rs` targets have one caller, `Skin::update` in `secondary/render.rs`. Its signature is unchanged.
- `water.wesl` is the fragment shader of the plaza pool material. The uniform struct is unchanged at six `vec4` values (96 bytes), checked by `water_optics_wgsl_size_alignment_and_offsets_match_16_byte_layout`.
- `evaluate_surface` and `WaterSurfaceSample` are unchanged and do not include glitter.

## Limitations

- No GPU run and no human playtest.
- The changed shader was not compiled by a GPU driver or a WGSL compiler. Its checks are the CPU mirror, shader text tests and the static audit.
- No frame time was measured. The change adds no uniform, texture or pass, and adds one directional shadow lookup per water pixel.
- The painted water in `forward.wesl` has no glitter path.

- **Rebase note:** Rebased onto `f7461e52f89b274c8141be647783b704d85338a5` (disjoint from `secondary/corrective.rs`, `water.rs`, and `water.wesl`); rebased code commit `98fbb8de35bb1a128aa047c242ce4bd062cab2de` is byte-identical in those files to tested commit `4e0e18ad545216d204cf9c7435d12eebedf88f4a` (Rust tests not rerun after rebase).
- **Rebase onto PR #193:** Rebased onto `d91f3db8a24f6a97e28c3d80a0add0def48d2055` (disjoint from `secondary/corrective.rs`, `water.rs`, and `water.wesl`); rebased code commit `4c4a8f5d05d16c6f000534a1856f1c2bc30e2910` is byte-identical in those files to tested commit `4e0e18ad545216d204cf9c7435d12eebedf88f4a` (Rust tests not rerun after rebase).
