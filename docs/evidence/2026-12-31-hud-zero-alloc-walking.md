# HUD rows that change on a walk no longer allocate

- Date: 2026-12-31 JST
- Tested commit: 2f6b9083cdd51924e1134f96a28f2b656ef3d8d1
- Base: main at df22b55797ebed6e3ef13d15cf3aca4d76e78c46
- Host: Windows 11, Intel Core i7-11370H, RTX 3050 Ti Laptop (not used), debug

## Commands

| Command | Passed | Failed | Skipped |
| --- | --- | --- | --- |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client hud::` | 31 | 0 | 0 (1529 filtered out) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The Cargo commands ran with dev and test debug info off, two jobs and incremental builds off. `elnath_client` has no library target, so the test command has no `--lib`.

- `filled_templates_match_direct_formatting_byte_for_byte` compares the position, resident, craft and clock templates with direct Fluent formatting in `en-US` and `ja-JP`: rounding edges and negative values, all three jobs, every recipe, and all 20 time and weather pairs.
- `walking_rewrites_rows_only_on_shown_changes_without_allocating` runs `refresh` and `fit` over 45 journals, each one movement tick further. It asserts 0 allocations and an unmoved row buffer on every counted frame where no other row changed, more than 8 such frames with a rewrite, and at least one with none.
- `steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites` still passes.

## Callers checked

- `hud::refresh` is the only production writer of the four rows. `hud::spawn` creates them.
- `clock_label` had one production caller, the clock row. It is now test-only.
- `HudState` and `CraftKey` are private to `hud.rs`.

## Limitations

- The reported baseline of 1,200-1,800 allocations per second was not re-measured. No live client was profiled, so the whole-frame allocation rate is unknown.
- Frames that change the gather, pack, profile, story, prompt, event, toast or other rows still allocate. So does the first refresh after a locale change, which builds the templates.
- The allocation count is per thread and covers the HUD systems run in the test, not Bevy text layout or rendering.
- The full workspace suite, a GPU or render run and a human playtest were not run.

## Rebase provenance

- Rebased onto `origin/main` `e22a10dbc0d6495f6c2ab7a58a3c7cf5bad538f6` (Commit 1 rebased SHA: `35833df4`).
- Resolved only generated `docs/ARCHITECTURE_MAP.md` by rerunning `python -I -B tools/generate_architecture_map.py`; verified `generate_architecture_map.py --check`, `audit_privacy.py`, and `git diff --check origin/main..HEAD` all pass on the rebased head.
- Verified `git diff 2f6b9083 35833df4 -- crates/elnath_client/src/hud.rs` is empty (bit-identical to tested commit `2f6b9083`, and `df22b557..e22a10db` touched zero lines in `crates/elnath_client/src/hud.rs`). Cargo tests were not rerun after this map-only rebase.
