# Silver Palace pavement glass (forge vault lights)

- Date: 2026-12-31 JST
- Tested commit: 510fccbba8f212d46e01639821056a897d14afe5
- Base: main at 8c0e212b29bb1bb1b07ab2f43666d0f732b6595a
- Host: Windows 11 desktop, CPU only, debug build

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0` on the tested commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --bin elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client facade:: -- --test-threads=2` | 40 | 0 | 0 ignored |
| `cargo test -p elnath_client --bin elnath_client -- street:: room:: scenery:: --test-threads=2` | 43 | 0 | 0 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |

## Callers checked

`scenery::spawn` → `facade::blocks` → `Facade::build` → `assemble` → `door` → `vault_light`. Unit tests ran over the houses of seeds 0 to 63.

- One insert of eight lenses on each forge and none on a cottage. It takes the end of the lowest tread away from the boot scraper, outside the central 1.20 m, and both sides occur.
- No triangle of the cut tread is coplanar with the frame or lenses. Below each lens centre the highest stone is the pocket floor.
- Far set: the forge's lowest tread stays the uncut 12-triangle box. The existing far vertex and batch totals are unchanged.
- Near set: forges have 11,704 to 11,952 triangles in 7 batches and cottages 7,608 to 11,368 in 6, within the 12,000 limit. The insert adds no batch.

## Small-lens fallback

`pavement_glass_luminance` was compared with an 8×8 supersampled reference over 32 quarter-pixel offsets. The reference models each octagonal lens as a circle of equal area.

| Lens diameter | Mean linear luminance drift | RMS error against unfiltered point samples |
|---|---|---|
| 1 px | 0.044% | 0.422 |
| 2 px | 0.740% | 0.104 |
| 4 px | 0.603% | 0.112 |

At 1 px, the change between consecutive horizontal quarter-pixel translations (4 rows, 4 steps each) was compared with the reference change. Temporal RMS error against unfiltered discrete disks is a ratio of 0.2312, a 76.9% reduction; the test requires at least 30%.

At 4 px all eight lens centres stay distinct at every offset.

## Existing tests changed

The far-mesh comparisons now use the far set's uncut tread. The profile test now pairs lots with the same boot scraper side, which also sets the insert's side. The insert is listed with the porch parts that may reach past the eave.

## Performance pass

The parts are built once with the facade. A forge gains 472 near triangles, the most of them in the frame, and no entity, batch, pass, per-frame work or simulation state. A forge now peaks at 11,952 of the 12,000 near triangles, leaving 48. Frame time was not measured.

## Good coding practices pass

Clippy and rustfmt are clean. No dependency or asset is added.

## Limitations

No GPU or Vulkan run, no capture and no human play. The patch fallback is not wired into rendering: the facade meshes are static and `facade.rs` has no camera or surface evaluation to call it from, so it is exercised only by tests. The near meshes draw the geometric lenses at every near-set distance. The lenses use the iron material with a pale tint and emit no light. The insert has no collision or interaction.
