# Wave P3-A: Studio cosmetics, Wagara weave taxonomy, thin-lens photo mode and clean PNG export

- Date: 2026-12-25 JST
- Tested commit: `80d50ae5141160cfaaf492be86fc5953e4ba5e5d` (blind-review fix commit over `ff44e3de1dd4d72926703be3109eba1b17889cec`)
- Base: `origin/main` at `acd33f1cece91f6e0cc7289a260c585a3d8c2a61`
- Host: Windows 11 desktop (CPU-only, Rust debug profile, `CARGO_BUILD_JOBS=4`, `--test-threads=4`, `--locked`)

## Commands (`80d50ae5141160cfaaf492be86fc5953e4ba5e5d`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_core -- --test-threads=4` | 98 unit (6 in `character::tests`, +2 new), 0 doc-tests | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client photo_export -- --test-threads=4` | 5 unit | 0 | 706 filtered out |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/photo_export.rs` | pass (exit 0, 0 findings across 1 runtime file) | 0 | 0 |

Prior initial-slice verification at `ff44e3de1dd4d72926703be3109eba1b17889cec` also passed `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=4` (`705` passed, `0` failed, `6` ignored) and `python -I -B tools/lint_hotpaths.py --strict` across all 4 client files (`customizer.rs`, `fitting.rs`, `framing.rs`, `photo_export.rs`; `0` findings).

## Scope and Passes

- **Blind-review fixes (`80d50ae5141160cfaaf492be86fc5953e4ba5e5d`):**
  - Widened `IrisMotif::next` and `WagaraWeave::next` in `crates/elnath_core/src/character.rs` to `i16` before `rem_euclid` so extreme `i8` step deltas (e.g. `Star.next(127)`) never overflow in debug or wrap incorrectly in release; added exhaustive `i8::MIN..=i8::MAX` coverage across all variants (`cyclic_steppers_handle_all_i8_directions_without_overflow`).
  - Updated `IrisCosmetics::is_heterochromia` in `crates/elnath_core/src/character.rs` to compute the shortest circular angular difference on the `360°` hue circle so equivalent `-180.0°` and `+180.0°` rotations return `false`; added boundary regression coverage (`heterochromia_wraps_hue_circle_at_180_degree_boundary`).
  - Removed the post-drop pathname `std::fs::remove_file(path)` cleanup on write/flush failure in `crates/elnath_client/src/photo_export.rs::export_clean_png` to prevent a TOCTOU unlink of a concurrent replacement file; incomplete files are retained and the `io::Error` is returned cleanly.
- **Version-1 save-compatible cosmetics & weave profile (`crates/elnath_core/src/character.rs`):** Extended `CharacterProfile` (keeping `version: 1`, `#[serde(default)]`, `skip_serializing_if` neutral omission, and checked deserializers) with `IrisCosmetics` (`left_hue`, `right_hue`, `limbal_ring`, `IrisMotif`, `pupil_scale`), `FaceCosmetics` (`lip_tint`, `eyeliner`, `freckles`, `blush`), and `WeaveProfile` (`WagaraWeave::{Plain, Asanoha, Seigaiha, Ichimatsu, Kikko, Herringbone}`, `scale`, `contrast`). Verified legacy v1 JSON deserializes with neutral defaults and invalid/NaN/out-of-range values are rejected cleanly on decode and `validate()`.
- **Customizer & fitting packers (`crates/elnath_client/src/customizer.rs`, `crates/elnath_client/src/fitting.rs`):** Added validated cosmetics/weave setters, cyclic steppers, and `reset_cosmetics`/`packed_cosmetics` on `Studio` without disturbing the 14 existing localized rows, `RigCaps`, or WCAG AA contrast tests. Added zero-allocation deterministic packers (`pack_wagara_params`, `pack_iris_params`, `pack_face_cosmetics`, `pack_profile_cosmetics` and safe profile getters) in `fitting.rs` that sanitize non-finite/out-of-range inputs and force neutral zero contrast on `WagaraWeave::Plain`.
- **Thin-lens photo mode & gaze anchor (`crates/elnath_client/src/framing.rs`):** Added presentation-only `PhotoCameraRig` (`24.0..=135.0 mm` thin-lens vertical FOV for a `24 mm` full-frame sensor height, `±45°` bounded roll, `CompositionGuide::{None, RuleOfThirds, GoldenRatio}`, `<= 6.0 m` 3D wall-safe collision tether reusing `boom()` and `BoomSpring`, `reduce_motion`-safe zero-roll + immediate snap clamping) and `GazeAnchor` enforcing `>= 1.8 m` virtual lens target distance. Preserved all existing optical portrait FOV (`38°/25°/17°`) and `BoomSpring` behavior and tests.
- **PII-free clean PNG export (`crates/elnath_client/src/photo_export.rs`, `crates/elnath_client/src/main.rs`):** Added `export_clean_png(path, width, height, rgba)` using `OpenOptions::new().write(true).create_new(true)` (refusing overwrites and symlink clobbering, and retaining incomplete files on write failure instead of unlinking by pathname), validating `1..=4096` dimensions and exact `width * height * 4` RGBA length, and sanitizing PNG streams to strictly `IHDR`, `sRGB` (Perceptual intent with verified IEEE CRC-32), `IDAT`, and `IEND`. Unit tests parse written disk files back to verify chunk allowlist compliance, pixel round-trip equality, metadata stripping, and `AlreadyExists` rejection.
- **Performance & Good Coding Practices Pass:** Zero non-test `.unwrap()`/`.expect()`, zero unbounded filesystem reads, zero `HashMap`/`HashSet` or wall-clock reads in runtime paths (`0` findings under `lint_hotpaths.py --strict`), zero hot-path heap allocations in `fitting` packers and `PhotoCameraRig::place`, and zero simulation/journal/replay mutation verified by `framing::tests::photo_camera_rig_is_strictly_presentation_only_with_zero_replay_impact`.

## Callers checked

- `customizer::decode_profile` exercises `CharacterProfile::parse` for legacy v1 JSON, valid cosmetics/weave v1 JSON, and rejection of out-of-range fields.
- `customizer::Studio::packed_cosmetics` exercises `fitting::pack_profile_cosmetics`, `pack_wagara_params`, `pack_iris_params`, and `pack_face_cosmetics`.
- `framing::PhotoCameraRig::place` reuses `framing::boom`, `framing::BoomSpring`, and `Valley::point` without touching `Chase` or `RegionJournal`.
- Runtime shader/HUD wiring (`silk.rs`, `silk.wesl`, `hud.rs`) and the four shared documentation indexes (`ARCHITECTURE_MAP.md`, `FEATURE_CATALOG.md`, `SYSTEMS.md`, `BACKLOG.md`) are deferred to the client rollup per Wave P3-A disjoint file ownership.

## Limitations

- CPU-only unit verification in `elnath_core` and `elnath_client` (targeted `photo_export` suite on `80d50ae5141160cfaaf492be86fc5953e4ba5e5d`); no hidden GPU/Vulkan capture run and no human playtest were executed in this leaf slice.
- Downstream `Silk` shader uniform consumption, HUD photo-mode overlay controls, and shared index updates remain open for the Wave P3 client rollup.
