# Wave P3-C: JLREQ kinsoku line-breaking, Kana viseme LUT, gamepad XHB-Lite, drift-immune glyphs, and single-prompt onboarding (`P75`, `P80`, `P107`)

- Date: 2026-12-25 JST
- Tested commit: 46e45a4cdad8b4e4b4298fa7fd0feade316667f8
- Prior slice commit: b4c66a0f0d433387b4517338994f13681c1b327d
- Base: origin/main at dce80629e605d32a21edc3d5e717c1877b753212
- Host: Windows x86_64, CPU debug (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands (at `46e45a4cdad8b4e4b4298fa7fd0feade316667f8`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client dialogue -- --test-threads=4` | 13 | 0 | 0 (634 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client viseme -- --test-threads=4` | 11 | 0 | 0 (636 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client input -- --test-threads=4` | 13 | 0 | 0 (634 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client glyphs -- --test-threads=4` | 6 | 0 | 0 (641 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client scaffold -- --test-threads=4` | 3 | 0 | 0 (644 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/dialogue.rs crates/elnath_client/src/viseme.rs crates/elnath_client/src/glyphs.rs crates/elnath_client/src/input.rs` | pass (exit 0; 0 findings across 4 runtime files) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

## Blind-Review P2 Fixes Verified

1. **`crates/elnath_client/src/dialogue.rs` (combining dakuten/handakuten width & break attachment):** Classified `\u{3099}`, `\u{309A}`, variation selectors (`\u{FE00}..=\u{FE0F}`, `\u{E0100}..=\u{E01EF}`), and ZWNJ (`\u{200C}`) as zero-width (`0` cols), excluded `\u{3099}..=\u{309A}` from `is_fullwidth`, and resolved base characters behind trailing combining marks via `prev_base_char` so `wrap_jlreq` never splits a combining accent from its base character while keeping kinsoku and CJK-to-ASCII breaks consistent with composed kana. Covered by `dialogue::tests::wrap_jlreq_keeps_decomposed_kana_dakuten_and_handakuten_zero_width_and_attached` (including `wrap_jlreq("か\u{3099}き", 2)`).
2. **`crates/elnath_client/src/viseme.rs` (decomposed kana voicing & yōon contraction):** Consumed combining voicing marks (`\u{3099}`, `\u{309A}`) right after base kana before checking for small yōon kana (`ゃゅょャュョ`, small vowels) and skipped stray combining voicing marks so decomposed kana produce zero extra silent intervals and preserve yōon contractions. Covered by `viseme::tests::decomposed_dakuten_and_handakuten_match_composed_timing_and_vowels` across composed vs decomposed Hiragana/Katakana pairs (`ぎゃ`, `ぱぴぷぺぽ`, `がぎぐげご`, `ぎゃー`, `ギュジョピャヴァ`, `ヷヸヹヺ`).
3. **`crates/elnath_client/src/glyphs.rs` + `crates/elnath_client/src/input.rs` (`CrossHotbarLite` binding-derived glyph labels):** Added `CrossHotbarLite::DEFAULT`, `CrossHotbarLite::slot_for_action`, `PromptControl::hotbar_action`, `glyph_label_for_binding`, `glyph_label_for_action`, and `glyph_label_with_hotbar` so chorded `PromptControl` labels (`Interact`, `Gather`, `Craft`, `CycleRecipe`, `Gift`, `UseItem`, `Dodge`) derive directly from `CrossHotbarLite`'s active bindings across `Xbox`, `PlayStation`, `Switch`, `GenericGamepad`, and `KeyboardMouse` while standalone controls remain cleanly separated. Covered by `glyphs::tests::hotbar_glyphs_match_cross_hotbar_lite_dispatch_across_all_families` and extended `input::tests::cross_hotbar_lite_dispatches_all_eight_slots_with_trigger_hysteresis`.

## Callers checked

- `crates/elnath_client/src/viseme.rs` (`sounds`, `duration`, `syllable`, `kana_to_viseme`, `kana_to_viseme_with_prev`): existing callers in `expression.rs`, `hud.rs`, `dialogue.rs`, and `live.rs` continue to drive `viseme::duration` and `viseme::syllable`; exercised by `viseme` (11 passed, including `live::tests::localized_speech_changes_hud_and_visemes_but_not_replay`) and `dialogue` (13 passed).
- `crates/elnath_client/src/dialogue.rs` (`wrap_jlreq`, `is_line_start_prohibited`, `is_line_end_prohibited`, `display_cols`, `line_cols`): pure-std leaf helpers exercised by 5 JLREQ *kinsoku* / decomposed-kana / mixed-ASCII / edge-case tests in `dialogue::tests`; existing `Speech` and locale parity checks across `assets/locales/en-US.ftl` and `assets/locales/ja-JP.ftl` exercised by `dialogue` (13 passed) and `scaffold` (3 passed).
- `crates/elnath_client/src/input.rs`, `crates/elnath_client/src/glyphs.rs`, `crates/elnath_client/src/scaffold.rs`: presentation-only leaf modules declared in `crates/elnath_client/src/main.rs`; `scaffold.rs` consumes `glyphs::{GlyphFamily, PromptControl, glyph_label}` directly and stays green (`scaffold`: 3 passed); `input` (13 passed) and `glyphs` (6 passed) exercise all 5 glyph families, all 8 `CrossHotbarLite` slots, live `dispatch`, and dynamic rebinding.

## Performance & Good Coding Practices Pass

- Zero heap allocations in `viseme::kana_to_viseme`, `viseme::kana_to_viseme_with_prev`, `viseme::sounds`, `viseme::duration`, `viseme::syllable`, `input::scaled_radial_deadzone`, `input::StickActivityHysteresis`, `input::CrossHotbarLite` (including `slot_for_action`), `glyphs::glyph_label`, `glyphs::glyph_label_for_binding`, `glyphs::glyph_label_for_action`, `glyphs::glyph_label_with_hotbar`, `glyphs::ActiveGlyphFamily`, and `scaffold::OnboardingScaffold`.
- `kana_to_viseme` uses an O(1) 86-entry `const HIRAGANA_LUT` mirrored across Hiragana (`U+3041..=U+3096`) and Katakana (`U+30A1..=U+30F6`) with zero panics and zero regex dependencies.
- `scaled_radial_deadzone` evaluates radial norm in `f64::hypot` internally to eliminate overflow/NaN/Inf hazards, clamps outputs to the unit circle (`<= 1.0`), and ramps continuously from `0.0` at `inner_deadzone` to `1.0` at `outer_deadzone`.
- `lint_hotpaths.py --strict` reports `0` findings across all 4 modified runtime modules (`dialogue.rs`, `viseme.rs`, `glyphs.rs`, `input.rs`).
- Strictly presentation-only: zero edits to `elnath_core`, `elnath_sim`, `elnath_net`, `elnath_worldgen`, `Cargo.toml`, `Cargo.lock`, save schemas, or simulation replay digests.

## Limitations

- `input.rs`, `glyphs.rs`, `scaffold.rs`, and `dialogue::wrap_jlreq` are verified by unit tests only and are not yet wired into `hud.rs` or `live.rs` (kept disjoint for parallel slice rollup).
- Hidden Vulkan GPU suites (`--qa-suite`, `--render-qa`, `--motion-qa`), live gamepad hardware testing, and human playtesting were not run on this slice.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally left untouched for disjoint ownership and will be regenerated at rollup.
