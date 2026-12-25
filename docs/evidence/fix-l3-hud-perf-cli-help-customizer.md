# Fix Swarm L3: Zero-alloc HUD cache, CLI `--help`/`--version` exit 0, 64 KiB `--profile` cap, `K` customizer capability hints

- Date: 2026-12-25 JST
- Tested commit: `4e29edb87beddf57eefa2ab23b74aecb80da00fa`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: `primary Windows 11 desktop`, Windows 11, CPU only, debug build (`CARGO_BUILD_JOBS=4`, `--test-threads=4`)

## Summary of changes

1. **CLI `--help` / `-h` / `--version` / `-V` exit 0 (`crates/elnath_client/src/main.rs`, `help.rs`, `help_tests.rs`):**
   - Added `CliAction::{Help, Version, Run}` and `Options::parse_cli`.
   - `--help` / `-h` prints static grouped usage/options (`help::cli_help()`) to stdout and returns `AppExit::Success` (exit `0`).
   - `--version` / `-V` prints crate version and `PROTOCOL_ID 0x454C4E4154480009` (`help::cli_version()`) to stdout and returns `AppExit::Success` (exit `0`).
   - Invalid arguments print static `help::cli_error()` to stderr without echoing untrusted values and return `AppExit::error()` (exit `1`).
2. **Bounded `--profile` read (`crates/elnath_client/src/customizer.rs`):**
   - Replaced unbounded `std::fs::read` with `read_profile_file` / `decode_profile`, enforcing `MAX_PROFILE_BYTES = 64 * 1024` (64 KiB) via regular-file + metadata check and `Read::take(MAX_PROFILE_BYTES as u64 + 1)`.
3. **Zero-allocation steady-state HUD refresh (`crates/elnath_client/src/hud.rs`):**
   - Added a `Copy + PartialEq + Eq` `HudState` snapshot cached in `Local<HudCache>` plus `Feedback::generation` so unchanged frames skip formatting, localization, and `Text`/`Node` writes completely.
   - Partial updates re-localize and write only the `Field` entries whose slice of `HudState` changed; `Speech` or `Valley` changes and newly added `Field` entities refresh cleanly.
   - Measured with `crate::heap::count()` in `hud::tests::steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites`: **0 heap allocations** and **0 `Text` rewrites** across 60 steady-state frames (and 0 across 30 steady-state active-toast frames); changing a single input (`Feedback::show`) rewrites exactly 1 field (`Field::Toast`).
4. **`K` customizer row capability hints (`crates/elnath_client/src/customizer.rs`, `hud.rs`):**
   - `RigCaps` collects every player-owned VRM root (`PlayerRig` plus any sibling `--overlay` `VrmHandle` parented under `Player`, matching `fitting::fit`) and unions their capabilities (morph targets, material layer group prefixes, palette paint names, `SpringJointProps`, or `ALL_ACTIVE` for `Aster`), while excluding non-player/resident VRMs.
   - `EditCache` tracks all player-owned `(Entity, is_aster, initialized)` roots in a reused scratch buffer plus `Wardrobe` and `Speech` `last_changed()` ticks and `was_open` state, ensuring changes to overlays, `Wardrobe`, or `Speech` while the editor is closed always refresh on reopen without stale cache.
   - Inactive rows render dimmed (`DIM_INK` / `MUTED`, `DIM_SELECT_BG` / `DIM_SELECT_FG` when selected) with the language-neutral `"-     --"` indicator and ignore `J`/`L` edits while preserving `U`/`I` cursor navigation and `Studio::adjust` API compatibility.

## Commands

### Verified on `4e29edb87beddf57eefa2ab23b74aecb80da00fa` (after Opus 5.5 review fixes)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- hud help customizer --test-threads=4` | 36 | 0 | 0 (512 filtered out) |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

### Prior run on `1882d266229b14be6750fde8f2a750f465d8d592` (unchanged files: `main.rs`, `help.rs`, `help_tests.rs`, `hud.rs`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client --bin elnath_client -- tests:: dialogue::tests::locale_flag_normalizes_and_falls_back_to_english --test-threads=4` | 519 | 0 | 5 ignored (`profile_sampling`, `mixer_routes_and_mutes_live_sinks`, release/hardware opt-ins; 22 filtered out) |
| `cargo build --locked -p elnath_client --bin elnath_client` | pass (exit 0) | 0 | 0 |
| `elnath_client.exe --help`, `-h`, `--version`, `-V`, `--unknown secret-token-value` | pass (5/5 exit & stream checks) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (42 assets, 884 crates, 0 errors) | 0 | 0 |

## Callers checked

- `crates/elnath_client/src/main.rs`: `main` CLI dispatch (`Options::parse_cli`), `tests::*` (all 5 CLI parsing unit tests pass on `1882d266`), and real compiled binary execution (`--help` exit 0 stdout, `-h` exit 0 stdout, `--version` exit 0 stdout with `PROTOCOL_ID`, `-V` exit 0 stdout, invalid flag exit 1 stderr with zero secret echo).
- `crates/elnath_client/src/dialogue.rs`: `locale_flag_normalizes_and_falls_back_to_english` (calls `crate::Options::parse`, passed on `1882d266`).
- `crates/elnath_client/src/help.rs` & `help_tests.rs`: `cli_help`, `cli_version`, `cli_error`, F1 controls card tests including replay/save invariance.
- `crates/elnath_client/src/customizer.rs`: `load` bounded 64 KiB read (`profile_read_is_bounded_at_64_kib`), `edit` capability hints (`inactive_rows_are_dimmed_for_yura_and_active_for_aster_and_partial_rigs`, `overlay_vrm_capabilities_union_with_base_rig_and_allow_edits`, `overlay_and_wardrobe_changes_while_closed_refresh_on_reopen`, `every_locale_keeps_the_columns_aligned`, `all_rows_edit_and_start_restores_launch_profile`).
- `crates/elnath_client/src/hud.rs` & `live.rs`: `hud::refresh` + `hud::fit` solo and connected callers (`steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites`, `longest_labels_stay_clear_of_their_neighbours`, `connected_help_and_news_share_the_hud_and_addressed_face_once`, `customizer_speaks_the_chosen_locale`, `localized_speech_changes_hud_and_visemes_but_not_replay`).

## Limitations

- CPU-only debug verification on Windows 11 (`primary Windows 11 desktop`). No hidden Vulkan GPU suite (`qa_suite`, `render_qa`, `motion_qa`, `crowd`) was run for this slice; GPU verification and shared index sync (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are deferred to the wave rollup.
- On `4e29edb8`, only `customizer.rs` changed relative to `1882d266`; the full 519-test `tests::` sweep and compiled binary CLI stream checks were run on `1882d266` and not re-run on `4e29edb8`.
- No human playtest or live window visual review of the dimmed `K` customizer rows on Yura vs. Aster (or with `--overlay`) was performed.
- Per-frame wall-clock HUD CPU time before/after in release builds was not measured (reported as unknown; steady-state allocation count is verified at 0 in debug tests).
