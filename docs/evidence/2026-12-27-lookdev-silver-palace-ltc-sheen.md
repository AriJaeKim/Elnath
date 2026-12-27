# Polymath 6.3 — multiple-scattering LTC sheen for wool and velvet

- Date: 2026-12-28 JST
- Tested commit: `4ace8f8a1b08b2f47094dd0b2070b952129aaec6` on `93a833a192bb1f9df59b4ce5e57be0149bb0c5f2`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11 Pro, Ryzen 7 7800X3D, Rust 1.100.1, dev and test profiles with debug information disabled

## Commands

Cargo ran with `CARGO_BUILD_JOBS=1`, empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1` and `RUST_TEST_NOCAPTURE=1`. The local target reused cached third-party dependencies. The workspace crates were built from this checkout. RAM/CPU before formatting, Clippy and tests were 57.5%/11.7%, 57.5%/27.8% and 53.7%/67.3% respectively. The highest sampled RAM load was 75.2%.

| Command | Passed | Failed | Skipped or filtered |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client silk` | 63 | 0 | 0 ignored, 0 measured, 985 filtered (967 unit, 11 motion_qa, 3 qa_suite, 4 render_qa) |
| `cargo test -p elnath_client reciprocal_pile_sheen_is_passive_over_a_white_diffuse_base` (repeat for peak values) | 1 | 0 | 0 ignored, 0 measured, 1,047 filtered |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates (exit 0) | 0 errors | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | both pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | index refresh deferred to rollup |

Strict shader audit output for Silk and the complete run

```text
PASS crates/elnath_client/src/silk.wesl (loc=1487, bindings=9, textureSample*=8, @if=17 [CONTACT_SHADOWS, DEPTH_PREPASS, HULL_NORMALS, MORPH_TARGETS, NORMAL_PREPASS, NORMAL_PREPASS_OR_DEFERRED_PREPASS, PREPASS_FRAGMENT, PREPASS_PIPELINE, REGIONAL, REGIONAL_QA, SCREEN_SPACE_AMBIENT_OCCLUSION, SKINNED, SOFT_TISSUE, UNCLIPPED_DEPTH_ORTHO_EMULATION, VERTEX_COLORS, VERTEX_NORMALS, VERTEX_UVS_A])
SUMMARY status=pass shaders=11 loc=3048 bindings=23 textureSample*=17 guards=19 errors=0 warnings=0
```

## Caller and compiler evidence from the original implementation

The following checks were recorded at `b1a92e6a74d5127732b055bc8a0e49545270d987`. The focused Rust suite ran again on the corrected shader. The standalone WESL/Naga probe and source comparison were not repeated.

- `silk::dress` and `Cloth::install` use `silk::fabric`. The selection test exercises the existing parser and the shader predicate's CPU mirror across all 41 Yura records and all three styles. Only `VH.Socks.wool`, `VH.Suit.wool` and `VH.JacketTrim.wool` qualify in Hybrid and Endfield. Synthetic velvet, mixed-case wool and the bare wool input used by generated scarf and jacket panels also qualify. The filtered suite covers the fabric inputs. I inspected the generated mesh installer separately.
- ZZZ, substring lookalikes such as `VH.ThreadWool.cotton`, crossed roughness/strength pairs, nonzero weave and other kinds bypass the layer. The rain test exercises `soak` through clear, rain, storm and breeze. Cloth stays dry. A source comparison specialized the fragment to `pile=false`, inlined the lamp tint and ink arithmetic, and restored the independent crease evaluation order. All 278 non-comment lines from the rim limit through the fragment matched the base.
- A local WESL and Naga probe compiled and validated the assembled Silk, mist and lantern shader against Bevy 0.20.1 in four forward configurations. It crossed skinned and unskinned meshes with contact shadows, depth prepass and SSAO enabled or disabled together. No derivative-uniformity diagnostics.

## Directional energy and grazing checks

The 12 supplied triples fit the multiple-scattering sheen LTC parameters from Zeltner et al., SIGGRAPH 2022 (Apache-2.0). Silk evaluates the polynomial in shader constants without a lookup texture. The CPU tests read those same constants. Sheen strength C is `fabric.z`, 0.85 for wool and 1 for velvet. Charlie is replaced only on the two pile records. The diffuse sun and GGX terms share the direct attenuation. The new lobe uses the actual shadow visibility with no 35% floor. Fill and the original lantern response receive the view attenuation once. Rim limiting and fog remain outside the layer.

The shader uses `sunny` directly for diffuse. The reciprocal sheen density includes `1/π`, so the fragment multiplies it by `0.5 * TAU` to match that diffuse scale. The Rust furnace sums `direct * z + π * C * min(Gv, Gl) * z` with `direct = 1 - C * max(Ev, El)` and multiplies by `2 / sample_count` (solid angle divided by π). This normalizes a white Lambertian to 1. Sun, visibility, wash and AO are unity. The test isolates the layer before the artistic ramp, GGX, ink, rim and fog. It checks 33 view cosines including both endpoints, 64 midpoint light cosines and 128 azimuths per view. Every view must stay at or below 1.000001.

| Material | Rust peak | Independent double-precision peak |
|---|---:|---:|
| Wool | 0.981069164 | 0.981178528 |
| Velvet | 0.979423740 | 0.979416196 |

The independent calculation summed powers of u and v directly and used tangent-plane azimuth for the projection at 65 views, 128 light cosines and 256 azimuths. A synthetic fit-boundary case at roughness 0.60 and unit strength peaked at 0.986563723. The Rust endpoint test checks 300 combinations of roughness, view cosine, light cosine and view-light dot, including zero, near-zero, normal and opposing directions. Densities stay finite, shear vanishes at normal incidence and the projected lobe is zero at zero light cosine.

## Wash and ambient occlusion

The Rust test checks the shader source for `pile_sun = sunny * wash * ao_tint` and the π-scaled lobe multiplied by `sunlight`. Only the new lobe receives these factors here. The existing GGX accent already includes wash and its own AO response.

A separate CPU calculation read the shader's cloth AO weight (0.68), style gains (0.90, 1.00) and wash weight (0.62). At fixed sun color and geometry, black tint alone left 38% of the neutral highlight. With SSAO openness zero and neutral tint, Hybrid retained 38.8% and Endfield 32%. Combining black tint and zero openness left 14.744% and 12.16%, respectively. Zero sun visibility eliminated the lobe in both styles. These are synthetic inputs.

## Performance and limitations

The base and tested shader have identical uniform declarations, 192 bytes in the Rust and shader layout checks, bindings 0–8, eight texture sampling sites, one normal-spread evaluation and one lantern call. Eligible fragments add two analytic fits and two density evaluations in place of Charlie. No new textures, CPU runtime allocations, draw submissions or dependencies. The filtered suite also passed the style cycling journal and replay test.

The correction addresses the review findings on sun units, wash and AO, and the pinned Apache-2.0 attribution in `NOTICE` and `silk.wesl`. Review of the corrected head, GPU captures and timing, and the four index updates remain for rollup. There was no hidden GPU run or human playtest. GPU pixel parity remains unverified.
