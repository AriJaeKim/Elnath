# Sway wind terms shared and steady sky, wind and horizon writes skipped

- Date: 2026-12-31 JST
- Tested commit: a1ca0183e324939e1fd5a3fdf0523705ceec0f80
- Base: main at e22a10dbc0d6495f6c2ab7a58a3c7cf5bad538f6
- Host: Windows 11 Home 10.0.26300, debug build, no GPU run (rustc 1.100.1)

## Commands

Cargo ran with `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- sway:: atmosphere:: horizon::` | 75 (13 `sway::`, 47 `atmosphere::`, 15 `horizon::`) | 0 | 1495 unit and 18 integration tests filtered out |
| `python -I -B tools/generate_architecture_map.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The test filters ran without `--lib` because `elnath_client` is a binary crate.

## Callers checked

- `Sway::pose` (`look.rs`, and tests in `garden.rs`, `street.rs` and `atmosphere.rs`): signature unchanged. `shared_wind_terms_match_the_lone_turn_bit_for_bit` compares the shared terms with the former formula bit for bit, including the transforms written by `sway::swing`.
- `sway::swing`: registered after `atmosphere::blow`, unchanged registration.
- `Sky` readers (`exposure.rs`, `trails.rs`, `sound.rs`, `introspect.rs`, and `ease`, `illuminate`, `blow` in `atmosphere.rs`): read the value only; none depends on its change tick.
- `EnvironmentWind` readers (`secondary.rs`, `secondary/spring.rs`, `secondary/render.rs`, `secondary/kawaii.rs`, `introspect.rs`): read the value only.
- `read_sky` and `blow` now write through `ResMut` once the resource exists, so a system not ordered against them can see a new value in the same frame instead of after the next command flush.
- `Horizon` change tick: read by `stage_neighbours`. `horizon::refresh` marks it changed when the centre moves or the held tiles change.
- `horizon::match_sky`: the cached air is reused only while the shade and render style are equal; covered by `match_sky_reuses_the_air_until_its_inputs_change`.

## Limitations

- No frame time, allocation or GPU measurement. No hidden GPU run and no person played it.
- Only the three module filters ran, not the full client or workspace suite.
- `read_sky` and `blow` still take `Commands`, so their command flush points remain.
- Wind gusts change on every live frame, so the wind write is skipped only when time is frozen or the wind is calm.
- A settled horizon already did little work per frame; the saving there is mainly while tiles are still loading, plus reusing the air.

## Rebase provenance

- Rebased onto origin/main 533c9c9c056c467ca920264bfee598d4ecd5e1a9 (Commit 1 rebased SHA: 6f28178c).
- Resolved only generated docs/ARCHITECTURE_MAP.md (via python -I -B tools/generate_architecture_map.py) and docs/BACKLOG.md (keeping both Client PR 2 and Client PR 3 checked); verified generate_architecture_map.py --check, audit_privacy.py, and git diff --check origin/main..HEAD pass on exact HEAD.
- Verified git diff a1ca0183 6f28178c -- crates/elnath_client/src/sway.rs crates/elnath_client/src/atmosphere.rs crates/elnath_client/src/horizon.rs is empty (all three modified Rust files are bit-identical to tested commit a1ca0183, and e22a10db..533c9c9c touched only hud.rs and docs). Cargo tests were not rerun after this rebase.
