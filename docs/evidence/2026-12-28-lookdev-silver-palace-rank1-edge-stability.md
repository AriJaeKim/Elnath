# Steadier hair and garment edges in Hybrid

- Date: 2026-12-28 JST
- Tested commit: 60c48023551e75312d60fad869ef6a3cfe03a821
- Base: main at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Home, CPU only, debug build, one Cargo job

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1 --exact <names>` | 1168 | 0 | 9 ignored in the source |
| `python -I -B tools/audit_shaders.py --strict` | 12 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 898 crates, 60 assets | 0 | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass (exit 0) | 0 | 0 |
| RTX 2080 Ti bright-point counts and pan shimmer at 720p and 1080p | unknown | unknown | Skipped (remote host) |

- The slice brief asked for `--lib`. `elnath_client` has no library target, so the tests ran with `--bin elnath_client`.
- One run of the whole suite passed a 30-minute limit on this host. The 1,177 listed tests were divided by name into three groups that ran side by side, one thread each, in six Cargo calls. Each test ran once in those calls.
- An earlier local version of this commit failed `angel_ring_stays_on_the_crown_for_every_style_and_sun`. That test expected the old text of the inner sheen line. The expected text was updated, the 0.36 half width it guards is unchanged, and every check above ran again on the tested commit.
- Ignored: four release timing profiles, two release benchmarks, two crowd checks that need Vulkan and a bundled VRM, and one mixer check that needs an audio output.

## What changed

- **Rim, crease contour, sky reflection, ring halo and inner sheen:** in Hybrid each averages its ramp over the width of the pixel. Before, they took one sample, or blurred the ends by a capped amount.
- **Strand and anisotropic lobes:** in Hybrid they also widen by the change of their own coordinate within the pixel, and their peak drops to match.
- **SMAA:** Full detail uses Ultra (threshold 0.05, 32 search steps, 16 diagonal). F9 Low uses High (0.1, 16, 8), the former setting for both. The render style never changes it. MSAA stays off, so depth stays single-sample.

## What the audit left alone

- GGX sun and lamp highlights already widen by the spread of the normal.
- Fold ink only darkens, has a cap and fades with distance.
- The weave fades by the larger `fwidth` of u and v, which also covers its diagonals when the UVs are not skewed.
- Eyes, lashes and painted detail do not use the new filter in their own drawing code.
- The hard leather and jewel accents show only in ZZZ, which keeps its look.
- The Silk uniform stays 192 bytes, and the `@invariant` positions are untouched.

## What the new tests measure

They run a CPU copy of the shader math. One test checks that copy against the `silk.wesl` text.

- The filtered ramps match a 512-sample average within 0.002, at footprints from 1e-6 to 1. They keep the total light of each edge within 0.2%.
- At a pixel width of 0.8 in N.V, variance as a rim crosses the pixel falls from 0.147-0.170 to 0.080-0.082 across all rim rows.
- Strand lobes keep at least 94% of their light at the widest footprint, and at least 99% up to a footprint of 0.4.
- GGX stays finite and under its shoulder from 0 to 90 degrees, for normal derivatives from 0 to infinity.
- With no footprint, which is what Endfield and ZZZ get, each new function returns its former point sample.
- `smaa_follows_f9_detail_and_ignores_the_render_style` changes detail and style in an app and reads the camera's preset.

## Naga check

A scratch program outside the repository assembled the Silk shader as `register` does. It used WESL 0.6.0, Naga 30.0.2 and the Bevy 0.20.1 shader sources. Naga validated it and wrote SPIR-V for five variants: color, color with SSAO and contact shadows, outline, regional and prepass. The prepass has the same SPIR-V size as on the base. The flags and constants were chosen by hand, so they may differ from a live pipeline.

## Callers checked

- `fragment` in `silk.wesl` calls the rim, `surface_crease`, `surroundings`, `hair_ring`, `strand_specular` and `anisotropic_sheen`. The branches around the new derivatives depend only on uniforms.
- `smooth_edges` runs in `PostUpdate` from `RegionPlugin`. It sets the preset when detail changes or a chase camera appears.
- The new system allocates nothing in its own code. This was read, not measured with an allocation counter.
- No simulation, journal or save code changed. The existing replay tests passed.

## Limitations

- No GPU run, hidden or visible, and no human playtest. Shimmer on screen is unmeasured.
- The GPU cost of SMAA Ultra and of the extra derivatives is unknown.
- The filter works within a surface. Outer silhouettes still rely on SMAA, which has no history between frames.
- Averaging lowers the peak of an edge thinner than a pixel. Overall screen brightness was not measured.
- `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md` and `docs/TOOL_RULESET.md` were outside this slice. The rollup must update them, including the SMAA preset.
