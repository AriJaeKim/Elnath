# Rollup PR #147: Online Panels, Pause Liveness, Hands, Audio and VRM QA

- Date: 2026-12-26 JST
- Tested commit: `c41162298e387bb230f95ebcc218f50454cf6d3d` (Commit 1, the integration commit). Commit 2, which follows it, adds only this file.
- Base: `origin/main` at `3fc4fe9caf860a3084e08d0863effd6324f9ab01`
- Host: Windows x86_64, CPU-only debug/test profile (headless, no GPU). Cargo commands ran one at a time with `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. The Python checks ran beside formatting and clippy.

## Merged slices

Each branch was merged `--no-ff` in this order.

| Slice | Commit | Evidence |
|---|---|---|
| 147-A, online panel parity | `1d7a64aec63ff41f1fbf82ad87ba1445a5544991` | [file](2026-12-26-ui-147a-online-panels-parity.md) |
| 147-B, pause liveness and refused links | `33ef31e5679b017e5e0b8db35566887f458b58b3` | [file](2026-12-26-net-147b-pause-liveness-and-n4.md) |
| 147-C, articulated hands (tests only) | `6561827a86cd6ec72baa9264b3a65201ea6368b0` | [file](2026-12-26-client-147c-articulated-hands-qa.md) |
| Audio A1, transitions and crafting cues | `81233ec9238fda8682c0108efe101dd0ee81e22a` | [file](2026-12-26-audio-a1-transitions-and-craft-cues.md) |
| Tools, VRM and mesh QA | `25607016c47634212b55129a2281001b7e363812` | [file](2026-12-26-tools-vrm-qa-hardening.md) |

## Integration changes

All of these are in Commit 1, after the slice reviews. They have not had their own review.

1. **Craft presses (`panels/craft.rs`):** `track_presses` follows the session on every frame a button is held. A tick that rewinds and catches up before the click now cancels the press.
2. **Effects budget (`sound.rs`):** `Voices::limit` keeps the summed peaks of all one-shot sounds at or below 0.98 of full scale.
3. **Mesh metadata (`tools/optimize_meshes.py`):** the comparison keeps JSON types, so `true` no longer equals `1`, and it covers cameras.
4. **UDP seat tests (`crates/elnath_net/tests`):** see below. No server code changed.
5. **Indexes:** refreshed the feature catalog, systems list, backlog, tool ruleset and architecture map. One catalog row still said that refused links stay open.

### A behavior change found while integrating

The first full run, at an earlier form of Commit 1 (`c7a6747de932639663c1e4c758b97573a56ff6f4`), failed two of the four-crate tests: `issued_tokens_recover_their_exact_seats_after_a_saved_restart_over_udp` ("timed out waiting for saved seat") and `revocation_and_live_rotation_over_udp` ("timed out waiting for refusal"). Each also failed three of three runs alone. Slice 147-B's evidence did not include either file.

Slice 147-B causes it. With only its refused-link close undone in a temporary edit, both tests passed. The server now removes a refused link at once, but netcode keeps that client id until the token timeout (3 s). The client's own disconnect packet used to release the id and now reaches a link the server no longer knows. A retry with the same id inside those 3 s never reaches admission. Revoked links already behaved this way.

Lightyear 0.31 has no public call that releases one client id, so the server code is unchanged. The test helper `leave_refused` now checks that the refused link is closed, then waits 200 updates, as the revocation test already did for revoked links. The limit is in the feature catalog and systems list, with an open backlog item.

## Commands

All of these ran on a clean checkout of exactly Commit 1, `c41162298e387bb230f95ebcc218f50454cf6d3d`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --no-fail-fast` | 916 | 0 | 30 `#[ignore]` |
| part: `elnath_core` | 112 | 0 | 0 |
| part: `elnath_worldgen` | 71 | 0 | 3 |
| part: `elnath_sim` | 509 | 0 | 16 |
| part: `elnath_net` | 224 | 0 | 11 |
| `cargo test --locked -j 2 -p elnath_client --bins --tests --no-fail-fast` | 968 | 0 | 21 `#[ignore]` |
| `python -I -B -m unittest discover -s tools -p <file>`, one process for each of 25 `test_*.py` files | 428 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

`tools/test_textures.py` needs Pillow, which `python -I` hides on this host, so that one file ran without `-I`.

Before the commit, the two changed UDP tests also passed two more runs each on the same source.

## Callers checked

- Craft buttons → `track_presses` → `handle_buttons` → `QueuedIntent` → `RegionIntent`: `online_craft_uses_replicated_previews_station_and_single_gameplay_clicks` accepts ticks 50, 100, 101 and refuses 50, 1, 51 and 50, 100, 60, 101.
- `Voices::play_effect` → `Voices::limit` → sink volume: `concurrent_effects_never_sum_past_full_scale`.
- `optimize_meshes.py` comparison: `test_metadata_types_and_cameras_are_preserved`.
- `links` → `ZoneServer::admit` → refused link closed, then a later handshake with the same client id: `tests/seat_recovery.rs`, `tests/seat_revocation.rs`.

## Performance and good coding practices

- **Performance:** a held craft button adds one session comparison per frame. The effects limit adds a pass over at most eleven playing effects. Frame time: unknown, not measured.
- **Good coding practices:** clippy passes with warnings denied. The panels still submit through the one intent queue, and the simulation remains the only authority.

## Limitations

- CPU-only headless tests. No GPU run, playtest or listening test.
- A refused or revoked UDP client is not told why, waits for its 3 s timeout, and cannot retry with the same client id before then.
- The effects budget leaves out the score, ambience and dialogue. The final device mix is not measured.
- Nothing in the desktop creates `EncounterAudio` or sends crafting and wildlife `Feedback` yet, so players will not hear the combat music or any of the ten new clips.
- Online plots show dashes for sites and reach, combat has no training-spirit HP or phase, and the civics investigation shortcut is off online. These need a protocol change.
- gltfpack and Sculta were tested with stand-ins, and glTF-Validator was unavailable.
- The live PostgreSQL tests need `ELNATH_DATABASE_URL` and did not run.
