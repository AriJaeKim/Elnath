# Spittlebug froth on tall meadow grass

- Date: 2026-12-31 JST
- Commit 1: 447882f1bf532b2178057c05140ced80a3933ea4 (rebased onto `3d49ee21` from tested commit `a552d4dc2aa3a0ac286d57ecdc57ea7a324d9d09` with regenerated `docs/ARCHITECTURE_MAP.md`; `00135c3a..3d49ee21` changed Rust source only in `elnath_worldgen` alongside documentation updates, so `crates/elnath_client/` and its 1,537-test total are bit-identical to `a552d4dc`)
- Tested commit (Cargo/clippy/fmt): a552d4dc2aa3a0ac286d57ecdc57ea7a324d9d09
- Base: main at 3d49ee217144308cf88ea043cdbd296bf3791c4a
- Host: Windows 11, CPU only, debug, `CARGO_BUILD_JOBS=2`, no incremental, no debuginfo

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test -p elnath_client --bin elnath_client garden:: -- --test-threads=2 --nocapture` | 29 | 0 | 0 ignored; 1508 filtered out by `garden::` |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | none |

## Numbers printed by the tests

- Geometry: 30 triangles over the bare tall tuft (three lobes of 10).
- Contact: worst blade gap 0.000000 m over 96 poses (32 full leans at unit scale and at the two extreme tall-tuft scales). The gap is the distance from a lobe's middle to the host blade, less the lobe's inscribed radius.
- Overlap: least margin 0.0016 m between the inscribed balls of the knee lobe and each other lobe, over the same 96 poses.
- Rate: 514 of 7656 tall tufts (0.0671) in 256 regions.
- Planting: 62 frothed tufts in 24 regions, 4 of which have none.

## Callers checked

`frothed` and `frothed_tuft` are called by `garden::plant`, which `scenery::spawn` calls. `froth_stands_only_on_chosen_tall_tufts_with_no_new_entity_or_material` runs `plant` over 24 regions and compares the frothed poses with the chosen tall sites, so none is on a cropped, sage or verge tuft. `tuft` now builds its blades through `blade`, `blade_edge` and `Brush::tuft_blades`; its existing 242-triangle, root and sward tests pass. Two existing tests were updated for the variant mesh: the sward test counts a mesh that starts with the tall tuft's points as tall, and the drey test expects one fewer mesh when removed grass carried froth.

## Limitations

No GPU run and no person has looked at it. Size, colour and whether neighbouring blades hide the froth are unreviewed. The full client and workspace test suites were not run.
