# Semi-PBR hair, fabric, leather, metal and skin response

- Date: 2026-12-24 JST
- Tested commit: `3e635d374926d6bf4c501cdfd40df63f04fe83fa`. The Rust and GPU tests ran just before the commit on the same `crates/`, `Cargo.lock` and manifests. Only `docs/` changed in between.
- Base: `origin/main` at `982e3945`, merged with the lighting foundation at `f8c68774`
- Host: Windows 11, Ryzen 7 7800X3D, RTX 2080 Ti (Vulkan, driver 621.40). Debug build for tests, release build for the captures and timing.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client -j 2 -- --test-threads=2` | 435 | 0 | 12: 11 need Vulkan, one needs an audio output |
| `cargo test --locked -p elnath_client --test qa_suite -j 2 -- --ignored --test-threads=1` | 2 | 0 | 0 |
| `cargo test --locked -p elnath_client --test render_qa -j 2 -- --ignored --test-threads=1` | 3 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -j 2 -- -D warnings` | pass, exit 0 | | |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 41 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |
| `--render-qa DIR --render-qa-part shade --avatar <local VRM>` | pass, exit 0: body 36.4% darker in shade | | |
| `--render-qa DIR --render-qa-part timing --avatar <local VRM>`, three runs each of base and new | 3 runs, exit 0 | 3 runs, exit 1: one base, two new, each with a p95 over the 16.6 ms limit | |

## GPU cost

The camera was 4.0 m away at 1920×1080, with 300 frames per case. Silk draws only in the opaque pass, so its median time is compared. The GPU clock moved between runs, so each value is scaled by four passes this change does not touch: SMAA, bloom, tone mapping and clustering.

| Case | Base, ms | New, ms | Added median, ms | Slowest new minus fastest base, ms |
|---|---|---|---|---|
| Midday/Clear | 1.81, 1.74, 1.80 | 1.76, 1.78, 1.71 | -0.03 | 0.04 |
| Night/Rain | 1.78, 1.71, 1.75 | 1.78, 1.90, 1.79 | 0.04 | 0.19 |
| Midday/Clear, prepass on | 1.19, 1.13, 1.18 | 1.24, 1.24, 1.16 | 0.06 | 0.11 |
| Night/Rain, prepass on | 1.27, 1.31, 1.25 | 1.28, 1.28, 1.37 | 0.01 | 0.12 |

Without scaling, the largest added median was 0.22 ms. Whole-frame medians moved between -0.41 and +1.54 ms with no pattern. Other sessions held the CPU at 97 to 99%, which also explains why base and new both missed the p95 limit.

## Callers checked

- `silk::dress` on a dressed local avatar with 41 materials: 20 stills in Hybrid, Endfield and ZZZ. Reviewed at the front and three-quarter views in four lights. Wool, satin, leather, metal, lace, tights and skin read apart. The face has no hard shadow patch.
- `silk::dress` on the bundled traveler: front, three-quarter and back views beside the base build. A soft curved edge on the cheek at Dawn and Dusk is in the base too. It comes from the painted face map.
- `cloth::Cloth::install` takes the new wool and cotton values through `silk::fabric`. Unit tests only.
- `silk::soak` reads `Shade` in solo, online and capture runs. A unit test covers rain and clearing. The Rain stills show wet leather and hair.

## Limitations

- All GPU runs were hidden. No person has played this build, so shimmer in motion is unproven. The highlight widening has a CPU test and stills only.
- The 15° face light sweep, the sheen curve and the energy limits are CPU copies of the shader formulas. No capture covers all 24 light angles.
- The Hybrid stills were taken before the last source edits: a moved comment and the unknown-material warning. The Endfield and ZZZ stills also predate the last change to the leather highlight limit.
- The six `motion_qa` tests that need Vulkan and the audio test were not run.
- A flat wet leather panel that faces the low sun still turns pale gray at Dusk/Rain.
- The ring limit on long hair assumes that `v` runs from root to tip.
- The local avatar is not in the repository.
