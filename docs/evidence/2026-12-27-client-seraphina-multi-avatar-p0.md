# Multi-avatar lookdev and registry checks

- Date: 2026-12-27 JST
- Tested commit: `b5d89ba2587ffbf26c51b6724ec617e37228106b`
- Review base: `feat/client-seraphina-multi-avatar-p0` at `276d543b5233b53e3b10f904f00f5706c4c41a3f`
- Original slice: `d0149a84f5eb63c79a8bfbc1c15d5d68e56e6f95` on `c46de5cffef35de37b8e57c448a314f3f9593fca`
- Host: Windows, Intel Core i7-11370H, Rust 1.100.1. Cargo used two build jobs, one test thread and disabled dev and test debug symbols.

## Callers checked

- Avatar registry tests exercise the Yura player default and Traveler (Aster) for residents, remote players and fallback. Explicit paths preserve their spelling. Only canonical matches to registered files receive a shipped ID.
- Silk dressing tests check that fallback face and iris maps, packed face channels and rose hair tips stay exclusive to bundled Yura. Other shipped and private rigs retain their own maps. Eye side falls back from mesh to primitive to material.
- Surface, outline and fabric tests cover all 82 bundled materials and synthetic exporter names. `SheerTights` and `BlackHosiery_01` use the tights fabric. `SheerTights/Teeth` retains mouth detail. Aster's `sole` and `jacket.sole` keep jewel paint, `Boot_Sole` gets scuffed leather and `Dress_Silk` gets satin.
- Motion QA, fitting and Studio share `Layer::from_material`. On the same cap geometry, `M_Headgear Gold` gives full scalp coverage while `coat.hair`, `outerwear.hair` and `accessories.hair` leave a bald head uncovered.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | Pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Pass (exit 0), no warnings | 0 | 0 |
| `cargo test -p elnath_client -- silk avatar` | 73 | 0 | 1 Vulkan integration test |
| `cargo test -p elnath_client -- --skip silk --skip avatar` | 901 | 0 | 23 ignored (16 Vulkan, 6 release, 1 audio) |
| `python -I -B tools/audit_shaders.py` | 11 shaders, no warnings (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | Pass (exit 0), no findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets and 898 crates (exit 0) | 0 | 0 |
| `git diff --check HEAD^ HEAD` | Pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | 1 (exit 1, stale map) | 0, refresh deferred to rollup #149 |

The two disjoint test runs cover the full client package. **974 passed, 0 failed, 24 ignored** (17 Vulkan, 6 release profiles or benchmarks, 1 audio output). The passing tests include 51 Silk, 10 avatar, 22 motion QA unit, 11 holdout, 5 fitting, 10 customizer and 8 help tests. Both `exported_materials_resolve_surface_outline_fabric_and_scalp` and `clothing_near_a_bald_head_does_not_count_as_cover` passed.

The first provenance check detected the edited avatar guide's stale checksum. The code commit updates its entry in `assets/PROVENANCE.json`. The whole `silk.wesl` file matches the review base byte for byte. Original base lines 585–640 match tested lines 587–642, SHA-256 `08595b80194881ae0f70d09e37f98acc142441db84fd94ac0ee2db25bac04a18`.

## CPU timing

A temporary Rust harness compiled the classifier functions from the three Git revisions into one executable with `rustc -O --edition=2024`. It read material names from the VRM JSON chunks before timing. Each pass called `custom_surface` for 41 Yura materials and `surface` for 26 layered and 15 plain Traveler materials, then `scalp_role` with the resolved kind. The harness checked all 82 kind, outline and scalp results for equality between the review base and the fix.

With Cargo idle, each revision warmed up for 1,000 passes. Nine rounds rotated the revision order. Each sample timed 10,000 passes with `Instant` and `black_box` on inputs and outputs. Values are median elapsed CPU-side time per 82 materials.

| Revision | µs per pass |
|---|---:|
| Original slice base `c46de5c` | 12.307 |
| Before review fixes `276d543` | 12.773 |
| After review fixes `b5d89ba` | 9.420 |

The fix reduced the median by 3.353 µs (26.3%) versus the review base. Scalp classification no longer allocates a lowercase copy of each name. Joined hosiery matching uses borrowed byte windows. This measures classification only, excluding VRM decoding, rendering and simulation.

## Limitations

Seraphina coverage uses synthetic material names and a synthetic third shipped ID. No Seraphina asset was added. No GPU capture, human playtest or full workspace run was performed. Project indexes and independent review of the new head remain for the rollup.
