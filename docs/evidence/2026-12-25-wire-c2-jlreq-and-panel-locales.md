# Wire C2: Japanese line breaking in the HUD and per-panel locale files

- Date: 2026-12-26 JST
- Tested commit: 031ee70f40259e4c7a741a91a1aeb65d33f6756a
- Earlier commit: ba35df5844108fa372114c909ccdb4d4310997c2, for the rows marked "earlier"
- Base: origin/main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows x86_64, CPU debug (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

Rows not marked "earlier" ran on the same files just before the tested commit, which fixes two review findings. Rows marked "earlier" were not rerun after that fix. Of those, the full client binary and the all-tools run used the files just before the earlier commit.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | exit 0, 0 warnings | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- dialogue:: hud:: --test-threads=4` | 32 | 0 | 0 (730 filtered out) |
| Earlier: full `elnath_client` test binary, `--test-threads=4` | 756 | 0 | 6 ignored (3 timing runs, 2 need Vulkan, 1 needs an audio device) |
| `python -I -B tools/audit_locales.py` | exit 0; 248 base keys, 8 panels, 16 panel keys per locale | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| Earlier: `python -I -B tools/audit_provenance.py` | 58 assets, 898 crates | 0 errors | 0 |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/dialogue.rs` | 0 findings | 0 | 0 |
| Earlier: `python -I -B tools/lint_hotpaths.py --strict` on `dialogue.rs` and `hud.rs` | 0 new findings | 12 existing `hotpath.unwrap` findings, so exit 1 | 0 |
| Earlier: all `tools/test_*.py` files | 382 | 1 failure, 1 import error | 0 |

- **Earlier lint:** the base versions of the two files report the same 12 findings, compared by rule and message.
- **Tools failure:** `test_check_passes_on_committed_map` fails because `docs/ARCHITECTURE_MAP.md` is stale. The rollup regenerates it.
- **Tools import error:** `test_textures.py` needs Pillow, which this host does not have. None of its tests ran.

## Behavior checked

- **Forced cuts beside spaces:** `wrap_jlreq_applies_kinsoku_to_ascii_punctuation_and_forced_cuts` checks that `wrap_jlreq("abcd !x", 4)` gives `abc` and `d !x`, not a line starting with `!`. It also covers two spaces, an opening bracket before a space, and text with no legal earlier cut.
- **Panel names ending in a newline:** `test_panel_name_with_trailing_newline_is_rejected` uses a stand-in directory entry, because Windows cannot create that name. The test fails with the old `.match()` call.
- **Japanese toast:** `ja_toast_never_starts_a_line_with_closing_punctuation` runs the live `refresh` over 72 messages at 1280 px. No line starts with a closing mark or ends with an opening one, no line passes 46 columns, and only spaces are dropped. At 760 px wide, and at UI scales 1.5 and 2, the laid-out glyphs stay inside the badge and the window.
- **English toast:** `english_toast_text_is_unchanged` checks that the text is identical and Bevy still wraps it. It also swaps locale both ways while a toast is up.
- **Memories:** `wrapped_memories_fit_their_panel_at_every_ui_scale` plays to a greeting in `ja-JP`, then lays out that world at eight UI scales from 0.5 to 3. It repeats this with a long four-line entry and with full-width text.
- **Panel files:** `panel_locales_load_and_reject_duplicate_keys` checks that the files on disk match the loaded table, that every key renders without the English fallback, and that a key repeated across files is a fault that keeps the first text.
- **Auditor:** it reports a missing pair, a missing or extra key, a variable mismatch, a repeated key, an unknown locale and a bad file name, each once with its path.

## Column count

- Columns are the text width divided by 0.6 em, the advance of the built-in font.
- The toast has 414 px of text at 15 px, which gives 46 columns, or fewer in a narrow window.
- Memories take the plate width from `resident.png` (348 px), which leaves 317 px at 14 px and gives 37 columns.
- A new column count reflows both fields without other HUD changes.

## Callers checked

- `dialogue::wrap_jlreq` is called by `Kinsoku::lay` in `hud.rs`, which `hud::refresh` calls for `Field::Toast` and `Field::Memories`. `RegionPlugin` in `live.rs` already schedules `refresh`.
- `Speech::new` callers are unchanged. It now loads nine files per locale.
- `tools/audit_locales.py` keeps its existing JSON fields and adds `panels` and `panel_key_count`.

## Performance and coding practices

- `steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites` still passes. The new per-frame check compares two column counts and allocates nothing. That test runs in English with no window, so it does not measure the Japanese path.
- Wrapping allocates only when a field's text or column count changes.
- No simulation, replay, save, network or dependency change.

## Changes beyond the wiring

- The line-start and line-end sets now include ASCII and half-width marks and the remaining JLREQ brackets.
- Symbols and emoji count as two columns, because a fallback font can draw them that wide.
- A forced cut steps back to a position both rules allow, looking past spaces on either side. If none fits in the line, it still cuts at the limit, so a run made only of closing marks can start a line with one.

## Limitations

- No player sees the panel strings yet. The 16 keys per locale load, but no panel reads them.
- The shipped `ja-JP` text is romaji, so in play the rules mostly affect ASCII punctuation. Kana and kanji were tested with fixture text.
- Text is left to Bevy while the window has no size. The windowless `live.rs` tests therefore do not exercise the wrapping.
- The layout tests use a real UI layout without a GPU. No Vulkan run, screenshot or human playtest was done.
- Romaji panel names have not had a native-speaker review.
- `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are left for the rollup.
