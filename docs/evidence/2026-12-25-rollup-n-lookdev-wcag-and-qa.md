# Rollup N: Client Lookdev, Expressions, Framing, Q1-B & RTX 2080 Ti Hidden Vulkan QA

- Date: 2026-12-25 JST
- Tested commit: `035e376b38c4862334d3cb94d9ca3fe5522b96d8`
- Base: `origin/main` at `de50964b784695699dc91b1e7ac3a90c8dcde5d3`
- Branch: `feat/rollup-n-lookdev-wcag-and-qa`
- Environment: Windows 11 x64, 8-core desktop CPU, 31.1 GiB RAM, NVIDIA GeForce RTX 2080 Ti (Vulkan, driver `621.40`); CPU tests in debug profile (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `--test-threads=4`); hidden Vulkan QA captures in `--release` profile

## Integrated Slices

1. **Wave N1-A** (`origin/feat/wave-n1a-cobble-seam-and-lamp-occlusion` @ `eb4875a85a8f68cb4e8a0a653a633deed9b2d174`, [slice evidence](2026-12-25-wave-n1a-cobble-seam-and-lamp-occlusion.md)):
   - Unified concentric plaza cobble UV/tangent parameterization (`align_cobble_uv`) with `2.4 m` `C^1` entering-road easing and analytical building wall occlusion (`MAX_WALL_BLOCKERS = 16`, `wall_blocker_visibility`) in `crates/elnath_client/src/{masonry.rs,masonry.wesl,gleam.wgsl}`.
   - Folded P2 review nit in `masonry.rs`: added `Vec2::new(-2.24, -1.0)` to the explicit inner-plaza perimeter sample list and aligned comments/evidence with the exact tested transposed samples (`(0.80, 2.24)`, `(-0.80, -2.24)`, `(1.0, 2.24)`, `(-1.0, -2.24)`).
   - GPU `--render-qa` caught a real Dusk/Rain wet-cobble highlight slide regression (`0.1187 m < 0.15 m`) once wall blockers stopped the south-side forge lamp from bleeding through the brick forge wall onto the plaza: `PUDDLE_ROUGHNESS = 0.055` narrowed the puddle GGX lobe while boosted stationary diffuse `pool` dominated the top-2% gain centroid. Fixed in `crates/elnath_client/src/masonry.wesl` (`lamp_rough = max(rough * rough, 0.012)`, `wet_sheen = max(puddle, 0.70 * film * level * masonry.pooling)`, balanced `pool`/`gleam` weights) without altering any QA threshold; verified `slide_m = 0.257 m` (`>= 0.15 m`) on full release `--render-qa`.
2. **Wave N1-B** (`origin/feat/wave-n1b-dotta-silk-crease-and-spring` @ `809712ef841c2e4b953b8e5d880b6525335f03ed`, [slice evidence](2026-12-25-wave-n1b-dotta-silk-crease-and-spring.md)):
   - `fwidth` `surface_crease` lines packed into existing 192-byte `Silk` padding (excluding face/hair/eye/lash/skin/tights), fallible `bake_hull_normals` smooth deduplicated miter normals with `hull_push_direction` parallel transport, opt-in critically damped `DampedSway`, and standalone `ShortCord3` 3-pendulum helper in `crates/elnath_client/src/{silk.rs,silk.wesl,sway.rs}`.
3. **Wave N2-B** (`origin/feat/wave-n2b-expression-grips-and-framing` @ `38fa16fe117f57e8af49268b34a9e4cc1d656cb2`, [slice evidence](2026-12-25-wave-n2b-expression-grips-and-framing.md)):
   - Oculomotor downward gaze-lid follow (`0.24x`, surprise-suppressed), deterministic LCG saccadic blinks (`> 22 deg`, `0.65 s` cooldown), and bounded bilateral FACS `AU6` eye-smile (`Face::arbitrate_with_au6`); Napier `-12 deg` wrist dorsiflexion power grip and `Preset::Precision` pinch (`grip_for_item`); optical K-studio vertical FOV targets (`38/25/17 deg`, `55 deg` chase restore) and 3-ray whisker `BoomSpring` wall occlusion in `crates/elnath_client/src/{expression.rs,hand_pose.rs,framing.rs}`.
4. **Wave Q1-B** (`origin/feat/wave-q1b-zero-alloc-curb-wcag` @ `1ad7e76f7b799ef94eedc2146251bbbe134d8ae2`, [slice evidence](2026-12-25-wave-q1b-zero-alloc-curb-wcag.md)):
   - Zero-alloc hot paths in `paint::soak`, `stamina::refresh`, and `practice::refresh`; `0.045 m` curb airborne hysteresis fix (`Paving` ground resolution in `secondary.rs`, inclusive `>= 0.08 m` drop threshold in `locomotion.rs`); `16`-triangle `footprint_mesh()`; WCAG 2.1 AA HUD/customizer/stamina palette contrast, `Fit::SMALLEST = 13.0 px`, `308 px` clock plate, and `324 px` practice board in `crates/elnath_client/src/{paint.rs,stamina.rs,practice.rs,secondary.rs,locomotion.rs,customizer.rs,hud.rs}`.
5. **Mandatory Indexes Updated:** `docs/ARCHITECTURE_MAP.md` regenerated, plus `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, and `docs/BACKLOG.md` updated to reflect all four landed slices while keeping unlanded sub-items `[ ]`.

## Commands (on `035e376b38c4862334d3cb94d9ca3fe5522b96d8`)

| Command | Passed | Failed | Skipped / Notes |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 warnings |
| `cargo test --locked -p elnath_client -- --test-threads=4` | 658 (`src/main.rs`: 656, `tests/motion_qa.rs`: 2, `tests/qa_suite.rs`: 0, `tests/render_qa.rs`: 0) | 0 | 21 (6 in `src/main.rs` opt-in profiles/audio/crowd, 8 in `tests/motion_qa.rs`, 3 in `tests/qa_suite.rs`, 4 in `tests/render_qa.rs` requiring Vulkan/desktop session) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (0 new findings) | 0 | 177 total findings across 136 runtime files vs 179 baseline (`-2`) |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 42 assets, 896 crates, 0 errors |
| `python -I -B tools/audit_shaders.py` | pass (exit 0) | 0 | 9 shaders, 2,301 LOC, 0 errors, 0 warnings |
| `cargo build --locked --release -p elnath_client` | pass (exit 0) | 0 | 0 |
| `elnath_client --smoke <out>/smoke` (release, hidden Vulkan) | pass (exit 0) | 0 | Verified `smoke/elnath.png` |
| `elnath_client --render-qa <out>/render_qa` (release, hidden Vulkan 1920x1080, all 4 parts) | pass (exit 0) | 0 | `failures: []`, 73 PNGs + `render_report.json` |
| `elnath_client --motion-qa <out>/motion_qa` (release, hidden Vulkan, stock Yura) | pass (exit 0) | 0 | `failure: null`, 9 PNGs + `motion_report.json` |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 findings across tracked files (run after Commit 2) |

## Sequential RTX 2080 Ti Hidden Vulkan QA Results (Hidden GPU Run Only, No Human Playtest)

### 1. `--smoke` (release, hidden Vulkan)

- Region tick `189` at `60 Hz` (`Dawn / Breeze`), `17/17` VRMs initialized with gaze and resolved expressions, `55` spring roots, `810` Silk meshes (`99` custom Silk surfaces, `55` outlines), `17` active animation players, `17` bound locomotion rigs, `17` fitted profiles, `16/16` bounded bundled chests, `5,149` GPU grass blades, `Hybrid` render style (`0` visible outlines), Yura sole clearance `[0.450, 0.280] mm`, soft tissue `9/9` regions on `41,257` vertices across `17` GPU meshes (`16` garments, max surface travel `13.94 mm`).

### 2. `--render-qa` (release, 1920x1080, all parts, `failures: []`, tick `6095`)

**GPU frame timing (300 frames per case; limits: `p95 <= 16.6 ms`, shading `+3.0 ms`, glow `+2.0 ms`):**

| Light | Case | p50 ms | p95 ms | max ms | Added p95 ms |
|---|---|---:|---:|---:|---:|
| Midday/Clear | low | 8.74 | 8.89 | 9.18 | - |
| Midday/Clear | prepass | 8.14 | 8.41 | 8.65 | - |
| Midday/Clear | shading | 9.87 | 10.20 | 10.36 | +1.31 |
| Midday/Clear | full | 10.14 | 10.45 | 10.75 | +0.25 |
| Midday/Clear | culled | 8.35 | 8.69 | 8.98 | - |
| Night/Rain | low | 9.00 | 9.26 | 9.47 | - |
| Night/Rain | prepass | 8.62 | 8.86 | 9.16 | - |
| Night/Rain | shading | 9.37 | 9.65 | 9.99 | +0.39 |
| Night/Rain | full | 10.75 | 11.08 | 11.53 | +1.43 |
| Night/Rain | culled | 8.52 | 9.10 | 9.64 | - |
| Dusk/Rain | low | 9.28 | 9.89 | 10.46 | - |
| Dusk/Rain | prepass | 8.59 | 8.75 | 9.14 | - |
| Dusk/Rain | shading | 9.78 | 9.93 | 10.24 | +0.05 |
| Dusk/Rain | full | 10.96 | 11.40 | 11.80 | +1.47 |
| Dusk/Rain | culled | 8.89 | 9.12 | 9.40 | - |

**Fit, Shade & Look:**

- **Prepass fit:** `18/18` avatar blink/body cases `0` holes and `0` differing pixels; `8/8` whole-scene headings max `5` visible changed pixels (`<= 20` limit), `0` control visible pixels; GPU vs CPU soft tissue `0` holes (`1` visible pixel on Face, `0` on Body).
- **Shade:** Body mean linear luminance drop `38.55%` (`0.2294 -> 0.1410`, limit `>= 35%`); `82` face shade stops max step `0.377` (`<= 0.5`).
- **Look:** `12/12` play views `0.00%` clipped (`< 1%`) and max `1.24%` near-black (`< 15%`); Dusk/Rain wet-cobble gaslamp highlight slide `0.257 m` (`>= 0.15 m`, `lamplight 0.1565`); Midday/Clear lamplight `0.0000` (`<= 0.002`); slow-pan sparkle `0.00139%` (`< 0.1%`); wall-foot occlusion `18.37%` beyond open ground (`>= 5%`); Night/Rain portrait contrast Face `4.57x` (`76,779` px), Body `5.54x` (`2,538` px, limit `>= 1.5x`).

### 3. `--motion-qa` (release, hidden Vulkan, stock Yura)

- `build_sha`: `035e376b38c4862334d3cb94d9ca3fe5522b96d8`, `build_dirty`: `false`, `failure`: `null`
- `1,200` samples (`tick 1320`, `0` skipped ticks), `atlas_digest`: `eaac44d497044cabf3685a936314e46727b4189e89bef152817b512d011a3379`
- Inventory: `23` chains (`23` stock roots, `0` owned), `20` colliders, `7` collider groups, `0` diagnostic errors
- Soft tissue: `17` GPU meshes (`16` garments), `41,257` vertices, `max_surface_mm: 13.94 mm`, `peak_drawn_mm: 12.94 mm`, `0` rejected ticks, `0` CPU mesh uploads, `1,141` offset uploads
- Turntable verdicts: `tune_pass: true` (`-60`, `-30`, `+30`, `+60` deg), `holdout_pass: true` (`-45`, `+45` deg), `0` exposed scalp vertices across all 6 views (`368` to `412` visible cranium vertices per view), all 6 framing checks passed.

## Callers Checked

- `masonry::soak`, `masonry::refresh`, `masonry.wesl`, `gleam.wgsl`: exercised by CPU unit suite (`masonry::tests::*`, `live::*`, `atmosphere::*`, `horizon::*`) and live hidden Vulkan `--smoke` and `--render-qa`.
- `silk::dress`, `silk::restyle`, `silk::soak`, `silk.wesl`, `sway::swing`: exercised by CPU unit suite (`silk::tests::*`, `sway::tests::*`, `fitting::tests::*`, `mesh_lod::tests::*`, `secondary::*`) and live hidden Vulkan `--smoke`, `--render-qa`, and `--motion-qa`.
- `expression::animate`, `hand_pose::Layer`/`Hands`, `framing::boom`/`Director::frame`: exercised by CPU unit suite (`expression::tests::*`, `locomotion::hand_pose::tests::*`, `framing::tests::*`, `live::tests::*`) and live hidden Vulkan `--smoke` and `--motion-qa`.
- `paint::soak`, `stamina::refresh`, `practice::refresh`, `secondary::solo`/`replicated`, `locomotion::Gait::advance`/`footprint_mesh`, `hud::spawn`/`refresh`/`fit`, `customizer::edit`: exercised by CPU unit suite (`paint::*`, `stamina::*`, `practice::*`, `secondary::*`, `locomotion::*`, `hud::*`, `customizer::*`) and live hidden Vulkan `--smoke` and `--motion-qa`.

## Limitations

- Hidden Vulkan GPU captures only (`--smoke`, `--render-qa`, `--motion-qa` stock Yura): no interactive human playtest, no listening test, no `--qa-suite` / `--qa-holdout` / `--secondary xpbd` / Aster override / crowd Vulkan re-run in this pass, and headless workspace crates (`elnath_core`, `elnath_worldgen`, `elnath_sim`, `elnath_net`) were untouched and not re-tested.
- All 83 captured PNGs and JSON reports were written outside the Git checkout for out-of-tree visual inspection.
