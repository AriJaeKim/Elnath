# W7-1: external garment materials and mapless face light

- Date: 2026-12-29 JST
- Tested commit: `7ce294ab8fecd9a4c2a17affa8821887d6690e65`
- Base: origin/main at 12ac981459481b65319095be66012167e9332379
- Host: Windows 11. One Cargo build job, one test thread, no debug symbols, no incremental build.

## Material names

| Name | Surface | Outline allowed |
|---|---|---|
| `Textile.Boots` | LEATHER | yes |
| `CS / Pewter` | METAL | yes |
| `CS / Pearl`, `B01 \| Pearl accents` | JEWEL | no |
| `Textile.Ribbon`, `CS / Bow` | SATIN | yes |
| `CS / Pique`, `CS / Lower`, `CS / Crease`, `CS / BaseLayer`, `CS / BaseTrim` | CLOTH | yes |

`part_paint` runs only when no existing token matches. `lower` and `crease` match only alone or after `CS`, so `eye_crease_p2` and `lower_eyelash` keep the default surface. `eyelid` is a new FACE name at the same low priority. `boots` counts as clothing in `scalp_role`, as `boot` does.

## Face light

The mapless fallback was too flat. A CPU copy of the face key, with the sun 30 degrees up, gives these values on the cheek turned from the sun:

| Sun yaw (degrees) | Before | After |
|---|---:|---:|
| 0 | 1.00 | 1.00 |
| 30 | 1.00 | 0.89 |
| 45 | 1.00 | 0.81 |
| 60 | 1.00 | 0.78 |
| 90 | 0.75 | 0.66 |

`mapless_face_relief` darkens planes turned from the light by at most 22%. It fades out in backlight and on undersides. The largest step between normals 10 degrees apart stays 0.138, under the 0.15 test limit. Endfield shows about 45% of the cut because it blends this key with `custom_face_light`.

The gate is a custom avatar whose face has no sweep map. Yura receives the bundled map, both traveler files carry their own and Aster is not custom, so none of them reach it.

## Callers checked

- `silk::dress` uses `custom_surface`, `surface` and `fabric`.
- `motion_qa::scalp` uses `scalp_role`. `secondary::cloth` uses `fabric`.
- Fitting and Studio use `paint_name`. The new names have no palette color, so palette edits still skip them.
- `material_tokens` now also splits on `|` for all its callers.
- Existing tests keep the surfaces of 41 Yura materials and 41 traveler materials (26 layered, 15 plain).
- Classification of all 11 names makes 0 heap allocations.

## Commands

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | exit 0 |
| `cargo test --locked -p elnath_client --lib silk` | exit 101, no library target |
| `cargo test --locked -p elnath_client --bins silk -- --test-threads=1` | 87 passed, 0 failed, 0 ignored |
| `cargo test --locked -p elnath_client --bins -- --test-threads=1 motion_qa fitting customizer avatar` | 71 passed, 0 failed, 0 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | exit 0 |
| `python -I -B tools/audit_provenance.py` | exit 0, 60 assets, 898 crates |
| `python -I -B tools/audit_shaders.py` | 15 shaders, 0 errors, 0 warnings |
| `python -I -B tools/audit_privacy.py` | exit 0, 0 findings |
| `git diff --check origin/main..HEAD` | exit 0 |

The two test runs share 2 tests, so 156 distinct tests passed. Clippy and tests ran on the working tree that became the tested commit, with no edits in between.

## Limitations

- `CS / Lower` and `CS / Crease` may be eyelid parts. In `yura.vrm`, `CS.lower.lash` is the lower lash and `CS.crease.lip` is the lid crease and waterline. They are CLOTH here because the slice specifies it. None of the 20 local VRM files checked contains any of the 11 names, so check the mesh in the real Seraphina file.
- No GPU run, capture or human playtest. The shader passed the static audit and CPU mirrors, but no driver compiled it.
- The other client unit tests, the workspace suite and the ignored Vulkan integration tests were not run.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are left for the rollup.
