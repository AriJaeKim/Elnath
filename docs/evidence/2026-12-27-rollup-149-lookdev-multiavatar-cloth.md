# Hair highlights, avatar materials and tailored cloth

27 December 2026 JST. The integration commit is `36cee0ec44c5c70e99767aca16ebc59dac269b55` on `main` at `54fbdcf61431ab78553483f806964233d7c11c4b`. The next commit adds only this file.

## Integration

| Input | Verified remote tip |
|---|---|
| [Hair coverage](2026-12-26-lookdev-polymath22-hair-angel-ring-filter.md) | `04c2f7c90771cc21c2fcbe96c1f740aeb7f44201` |
| [Avatar registry, materials and scalp checks](2026-12-27-client-seraphina-multi-avatar-p0.md) | `c8eb4f61c142ac34b374c8ee291f9cfb28ec5ca0` |
| [Signed cloth bending](2026-12-27-client-polymath24-signed-rest-angle-cloth.md) | `e98e9df1c515d287e8f5533c98996f7ee9350d1c` |

All eight input commits were applied in order and folded into the integration commit with the four index updates. The initial Clippy run caught a test helper added on the newer base that still referred to the removed `ASTER` constant. `register_test_aster` now uses `TRAVELER.file` for `dressed_aster_keeps_the_same_journal_across_presentation_clocks`, which passed. This was the only source adjustment beyond the three slices. The shader block from `fn ring_coverage` through the closing brace of `hair_ring` matches the hair tip byte for byte (SHA-256 `c23cc0eb11324c417e2d801fa0a5bf127655b50c58678a8f62cb4d8edf7d9fcb`).

## Scalp coverage follow-up

Commit `8fab4615a6bf6414e4301c676492e447d71237b0` fixes clothing and hosiery counted as scalp cover. The following commit updates only this evidence. Hosted CI runs Clippy and tests for headless crates only.

On the same synthetic cap, `garment.hair`, `Hair_SheerTights`, `sleeve.hair`, `cape.hair` and `VH.Suit.hair` all returned `Role::Other` with zero coverage. `M_Headgear Gold` and `headgear.boot` retained full coverage. A separate local Rust comparison against `0852102f57764222d4687dd690bc1139dc778075` found identical shader kind, outline and scalp role for all 82 bundled materials (41 Yura, 26 layered Traveler, 15 plain Traveler).

| Local check on the fix | Result |
|---|---|
| `cargo fmt --all -- --check` | Clean |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Passed, no warnings |
| `cargo test -p elnath_client -- silk avatar cloth` | 117 passed, 0 failed, 2 ignored, 900 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | Current after regeneration |
| `python -I -B tools/audit_shaders.py` | 11 shaders, 0 errors, 0 warnings |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --check 54fbdcf6 HEAD` | Clean |

The focused run includes the expanded `clothing_near_a_bald_head_does_not_count_as_cover` test. The release benchmark and Vulkan capture remained ignored. Combined test output SHA-256 was `6ba93595e9b4eaf1d05f4d8876658b3ead205a550693d382eacce636e1486653`. The full workspace run below applies to the original integration commit only.

## Original integration verification

Windows, Rust 1.100.1, unoptimized profiles. Cargo commands ran sequentially with two build jobs, one test thread and dev/test debug info disabled. The CPU guard interrupted an early build and the first workspace run. Counts below come from completed runs only. Another build stopped when Windows dropped the empty wrapper setting. The completed checks used an explicit empty `RUSTC_WRAPPER` in the child environment and reused compiled dependencies. The focused run enabled `RUST_TEST_NOCAPTURE=1` to retain measurements.

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | Clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed, no warnings |
| `cargo test -p elnath_client -- silk avatar cloth` | 117 passed, 0 failed, 2 ignored, 900 filtered out |
| `cargo test --workspace` | 1,948 passed, 0 failed, 57 ignored across 85 test summaries |
| `python -I -B tools/generate_architecture_map.py --check` | Current after regeneration |
| `python -I -B tools/audit_shaders.py` | 11 shaders, 0 errors, 0 warnings |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates, 0 errors |
| `python -I -B tools/audit_locales.py` | 251 keys and 214 panel keys per locale, 0 errors |
| `python -I -B tools/audit_save_compat.py` | Protocol 13, 0 errors |
| `git diff --check` and `git diff --check 54fbdcf6 HEAD` | Clean |

Focused tests overlap the workspace total. The focused skips were a release benchmark and a Vulkan capture. Workspace skips include 17 Vulkan tests, 8 live PostgreSQL tests, 1 audio-device test and 31 opt-in benchmarks, profiles, soaks or sweeps. Combined stdout and stderr SHA-256 digests are `857fbf122d89eab69fe56900777e9b9afb6d111f953b234dde235265e6547692` (focused) and `e8a8f005b3ea3dbebf1cd28a80a8c1ac236f0ad474416ef2f8627e59b7d3e694` (workspace).

## Measurements and callers

- `silk.wesl::hair_ring` uses `ring_coverage` for the core. The CPU mirror covered 8,514 footprints with a maximum absolute error of 0.000018240. Across six dry and wet profiles the synthetic moving crest reduced variance by 95.338% to 98.227% versus point sampling. The uniform stays at 192 bytes.
- `avatar::register_from` resolves Yura and Traveler by canonical path. `silk::dress` limits rose tips and bundled map fallbacks to Yura. Fitting, Studio and scalp QA use `Layer::from_material`. The [slice benchmark](2026-12-27-client-seraphina-multi-avatar-p0.md) measured 12.307 µs on the original base, 12.773 µs before review fixes and 9.420 µs afterward per 82 materials. This separate optimized classifier benchmark was not repeated during integration. Seraphina coverage is synthetic. No third rig ships.
- `Skin::update` calls `Cloth::step` on procedural cloth. Across 12 fixed steps, the same recovery fixture took 3,136.7 µs/step with angular constraints disabled and 4,078.1 µs/step with 586 hinges enabled (+30.0%). Pooled RMS angle error fell from 0.0161966 to 0.0042639 rad (73.67%). These are instrumented CPU times from one short run. Eight ordered sweeps had zero crossings and a minimum layer gap of 1.505658 mm. Warmed steps and display fitting recorded zero heap allocations.

RTX 2080 Ti captures, including `AvatarPan` temporal variance and frame timing, remain deferred. No live GPU pipeline, release frame budget or human playtest was verified in this rollup.
