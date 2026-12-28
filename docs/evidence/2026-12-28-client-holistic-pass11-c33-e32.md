# Shared-workshop grouping (C33) and speaker-anchored reply caption (E32)

- Date: 2026-12-28 JST
- Tested commit: 0f394161cc59a8a22cdd1e44e19f23021199c06c
- Base: main at a7e646a05db14d494c5d527f3cd365b2b4588ff3
- Host: Windows 11 Pro, debug build, `CARGO_BUILD_JOBS=1`, no incremental, no debuginfo, one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client hud:: -- --test-threads=1` | 28 | 0 | 0 ignored, 1151 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client dialogue:: -- --test-threads=1` | 14 | 0 | 0 ignored, 1165 filtered out |
| `cargo test --locked -p elnath_client --bins -- --test-threads=1` | 1170 | 0 | 9 ignored |
| `python -I -B tools/audit_locales.py` | pass (exit 0, 0 errors) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | fail (exit 1; 60 assets and 898 crates audited) | 2 errors | 0 |
| `git diff --check a7e646a05db14d494c5d527f3cd365b2b4588ff3..HEAD` | pass (exit 0) | 0 | 0 |

`--bins` replaces the requested `--lib`: `elnath_client` has no library target, so `--lib` exits 101.

### Provenance failure

Both errors are stale hashes in `assets/PROVENANCE.json` for the edited locale files. That file was outside this slice's ownership. The rollup must set these `sha256` values and rerun the audit:

- `assets/locales/en-US.ftl`: `fdb3399bb56444878c14d6583c993e74ce78ab04d4dcf3bdf98230c866cdd19e`
- `assets/locales/ja-JP.ftl`: `b85b89dae22340bf733ec082ed55f4ac5ba1c55701e0bf3f2e8505728cd611d8`

## New and extended tests

All are in `crates/elnath_client/src/hud.rs` and ran in the client test commands above.

- `shared_workshop_matrix_counts_lots_and_never_claims_presence`: 48 fixtures (one shared lot, a second real local lot or a foreign lot; same or different name, home equal to or different from work, two orders, two locales).
- `workshops_keep_regions_apart_and_skip_unknown_lots`: the same slot in another region stays distinct; a missing lot is unknown.
- `caption_anchor_matrix_stays_on_the_speaker_and_off_protected_areas`: 72 sequences (2 speaker orders, 2 approaches, 2 locales, 3 viewport widths, visible, occluded or offscreen) through the real `refresh` and HUD layout.
- `caption_picks_the_speaker_in_either_spawn_order`: both speakers, both spawn orders, same rectangle.
- `caption_returns_to_the_toast_without_its_speaker`: a speaker never spawned and one despawned after anchoring.
- `a_region_crossing_drops_the_anchor_for_good`: A to B to A, crossing before or after the first HUD draw, then a new reply anchors again. Replies go through `Conversation::present_reply`.
- `caption_sides_hysteresis_and_ties` (now includes the 0.25 px shift where left must beat a 0.5 px nearer right), `a_building_between_camera_and_speaker_is_occlusion`, `a_reply_names_its_speaker_until_another_message_replaces_it`.
- The steady-state HUD allocation test now also follows an anchored caption for 30 updates with 0 allocations.

## Callers checked

- `Conversation` reads `Res<Valley>`, and `present_reply` passes that region and the speaker slot to `Feedback::speech`. Its callers in `live.rs` (2) and `online.rs` (3) are unchanged. No system takes `ResMut<Valley>`, so the added read cannot conflict.
- `hud::refresh` gained the `Stage` system parameter. It is registered in `live.rs` for the game and in `live.rs` test apps, which compiled and passed.
- `Feedback::show` clears the speaker, so rejections, products and progress messages stay on the fixed toast.
- Protocol, replay and simulation code is unchanged.

## Deviations

- The grouping line reads "Two workers / one workshop", not "Two workers · one workshop": base locale bundles must be ASCII (`bundles_match_and_every_message_renders`).
- "Comparing inspected profiles" is the nearest resident against the valley's public residents, shown above their memories.

## Limitations

- No GPU run and no human playtest.
- A crossing is detected when `hud::refresh` sees another region. Leaving and returning between two frames would go unseen.
- Protected areas are painted HUD nodes only. No screen rectangles exist for world signs or banners, so the caption can cover them.
- Occlusion uses building boxes and nearer faces, not terrain or props.
- The face is a fixed head-height rectangle, not the head bone. The camera transform is the previous frame's.
- A tie means another face is nearly as close to the caption as the speaker's.
- Reduced motion reads `PhotoCameraRig::reduce_motion`. Only tests set it, so a player cannot currently turn that fallback on.
- Cross-region shared workplaces do not occur in generated worlds; the distinction is covered by the pure test.
- `FEATURE_CATALOG.md`, `SYSTEMS.md` and `BACKLOG.md` are left for the rollup.
