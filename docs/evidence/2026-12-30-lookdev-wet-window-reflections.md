# Lit front windows in wet setts

- Date: 2026-12-30 JST
- Tested commit: `e27ef539bca00c8a6850cae3ba855c0493cd83c0`
- Base: `origin/main` at `53a4ac8b7088ee1c3f192e7fa5c28bc28ea758fb`
- Host: Windows 11, unoptimized dev and test profiles, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

**Nobody has seen this change rendered.** No GPU run was made.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -p elnath_client --bin elnath_client masonry:: -- --test-threads=2` | 35 | 0 | 0 ignored, 1321 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client facade:: -- --test-threads=2` | 26 | 0 | 0 ignored, 1330 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client atmosphere:: -- --test-threads=2` | 43 | 0 | 0 ignored, 1313 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | — | — |
| `python -I -B tools/audit_privacy.py` | 0 findings (exit 0) | — | — |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets (exit 0) | 0 errors | 1 inactive optional crate |
| `python -I -B tools/audit_shaders.py --strict` | 15 shaders (exit 0) | 0 errors, 0 warnings | — |
| `git diff --check origin/main..HEAD` | pass (exit 0) | — | — |

The mirrored struct fields, `pane_cover`, `pane_hit` and `facade_mirror` were also copied into a temporary module outside the repository, which `naga 30.0.2` parsed and validated. That did not cover the rest of `masonry.wesl`, including the fragment shader changes.

## Callers checked

- `atmosphere::illuminate` publishes `PaneGlow`: `shared_room_tracks_capped_paper_without_steady_state_writes`.
- `masonry::soak` uploads the glow and rectangles to setts only: `soak_populates_plaza_seam_and_wall_blockers_and_skips_steady_state`.
- `masonry::refresh` and `pack_wall_blockers` pair rectangles with their wall: `packed_panes_stay_with_their_own_wall`.
- `facade::front_panes`, built from the same openings as the glass: `front_pane_rectangles_bound_the_actual_glass`.
- The CPU mirror of the shader: `only_a_wet_visible_lit_pane_adds_reflected_glow` (24 cases) and `mirrored_panes_fade_out_by_eighteen_metres`.

## Performance and code pass

- No new camera, pass or texture. The rectangle tests run only on setts that already mirror houses while the windows are lit, for at most four rectangles on each of two walls. GPU time was not measured.
- Each stone material uniform grows to 1648 bytes. Uploads stay change-gated.
- The openings are defined once in `facade.rs` and used by the mesh, the room and the reflection.

## Limitations

- Oriel windows are not mirrored because they project off the wall plane.
- Glazing bars, curtains, shutters and the balcony do not cover the mirrored panes.
- Tests run a Rust mirror of the shader math. A hidden Vulkan run and a human playtest are open.
