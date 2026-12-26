# Rollup PR #147: Online Panels, Pause Liveness, Hands, Audio and VRM QA

- Date: 2026-12-26 JST
- Tested commit: `7c8234f34a168eb4be52b2d84b9fa3499e6cdd8c`, the fixes for the first review round. The commit after it changes only this file.
- Reviewed before the fixes: `2cc2492543ae99c0b5edadfa9dd62e36385a4c65`, on top of the integration commit `c41162298e387bb230f95ebcc218f50454cf6d3d`.
- Base: `origin/main` at `3fc4fe9caf860a3084e08d0863effd6324f9ab01`
- Host: Windows x86_64, 8 logical CPUs, headless, no GPU run. Tests used the debug/test profile and the timings below the release profile. Cargo used `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. The Python checks ran beside formatting and clippy. Cargo builds ran one at a time. The client suite then ran on three cores beside the other crates on four.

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

These were made in the integration commit, after the slice reviews. The first review round covered them.

1. **Craft presses (`panels/craft.rs`):** `track_presses` follows the session on every frame a button is held. A tick that rewinds and catches up before the click now cancels the press.
2. **Effects budget (`sound.rs`):** `Voices::limit` keeps the summed peaks of all one-shot sounds at or below 0.98 of full scale.
3. **Mesh metadata (`tools/optimize_meshes.py`):** the comparison keeps JSON types, so `true` no longer equals `1`, and it covers cameras.
4. **UDP seat tests (`crates/elnath_net/tests`):** see below. The integration commit changed no server code. The review fixes did.
5. **Indexes:** refreshed the feature catalog, systems list, backlog, tool ruleset and architecture map. One catalog row still said that refused links stay open.

### A behavior change found while integrating

The first full run, at an earlier form of the integration commit (`c7a6747de932639663c1e4c758b97573a56ff6f4`), failed two of the four-crate tests: `issued_tokens_recover_their_exact_seats_after_a_saved_restart_over_udp` ("timed out waiting for saved seat") and `revocation_and_live_rotation_over_udp` ("timed out waiting for refusal"). Each also failed three of three runs alone. Slice 147-B's evidence did not include either file.

Slice 147-B causes it. With only its refused-link close undone in a temporary edit, both tests passed. The server now removes a refused link at once, but netcode keeps that client id until the token timeout (3 s). The client's own disconnect packet used to release the id and now reaches a link the server no longer knows. A retry with the same id inside those 3 s never reaches admission. Revoked links already behaved this way.

Lightyear 0.31 has no public call that releases one client id, so that wait remains. The test helper `leave_refused` now checks that the refused link is closed, then waits 200 updates, as the revocation test already did for revoked links. The limit is in the feature catalog and systems list, with an open backlog item.

## Review fixes

Three independent reviews covered `2cc2492543ae99c0b5edadfa9dd62e36385a4c65`. Two asked for changes and one accepted it.

| Finding | Fix | Check |
|---|---|---|
| A retry inside the 3 s client id hold, or a malformed or wrong-key handshake, left an unclaimed UDP link on the server | `discard_unclaimed_udp` (`server.rs`) runs after each frame's packets are sent and removes every link that no connection claimed | `tests/udp.rs`: two retries during the hold, one after it, and four malformed datagrams. With the cleanup disabled it fails with 2 links instead of 1 |
| A held craft Start press could start a different recipe from the one it began on | The press records its recipe and ends when the recipe changes, even if it changes back | `a_held_start_press_submits_only_the_recipe_it_began_with`. With the recipe comparison disabled it fails with a queued Start |
| The mesh comparison ignored mesh names and mesh extensions | Both are compared, so a renamed eye mesh is refused | `test_mesh_names_and_extensions_survive_packing` |
| Vertex schema and skin skeletons used Python equality, so `true` matched `1` and `false` matched `0` | They are compared with their JSON types | `test_vertex_schema_and_skins_keep_json_types`, `test_offset_without_a_view_must_be_the_number_zero` |
| Lost asset and root extras were accepted, and the normalized flag of bind matrix accessors was ignored | Asset and root metadata are compared with their JSON types, and vertex, index, animation and bind matrix accessors all need a real boolean | `test_skin_mesh_asset_and_root_metadata_survive_packing`, `test_every_accessor_normalized_flag_is_a_boolean` |
| Required accessor bounds could be lost or wrong | Position and animation time bounds must be present and match the data | `test_required_bounds_survive_packing` |
| Integer skin weights had a tolerance | Normalized integer weights must sum to exactly one | `tools/test_validate_props.py` |
| Online civics labels were fixed English text | Three Fluent keys in English and Japanese | `online_civics_refreshes_the_board_and_never_guesses_a_clue` checks the Japanese text |
| No before/after timings, and a wrong craft caller chain in this file | Both are below | |

The new Python tests also fail against the tools as reviewed.

## Commands

All of these ran on a clean checkout of exactly `7c8234f34a168eb4be52b2d84b9fa3499e6cdd8c`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --no-fail-fast` | 916 | 0 | 30 `#[ignore]` |
| part: `elnath_core` | 112 | 0 | 0 |
| part: `elnath_worldgen` | 71 | 0 | 3 |
| part: `elnath_sim` | 509 | 0 | 16 |
| part: `elnath_net` | 224 | 0 | 11 |
| `cargo test --locked -j 2 -p elnath_client --bins --tests --no-fail-fast` | 969 | 0 | 24 `#[ignore]` |
| `python -I -B -m unittest discover -s tools -p <file>`, one process for each of 25 `test_*.py` files | 434 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

`tools/test_textures.py` needs Pillow, which `python -I` hides on this host, so that one file ran without `-I`.

`persistence::repair_commits::tests::a_store_that_never_answers_or_panics_leaves_the_repair_waiting` reached its 10 s limit in two earlier runs under load, once before the review fixes were committed and once at `0c0d016e7be3f15ff0a4320d676798af06f96c08`. The fault is in the test, and `origin/main` has the same file. A dead worker is only noticed at the next submission, 300 polls later, and the test slept between polls. Under load those sleeps can add up to more than the limit. It now polls through that pause without sleeping. With eight copies and six busy loops on two cores, the old test failed 16 of 16 runs and the new one passed 16 of 16.

Two other full runs at earlier forms of the tested commit, `836444be1cf67b369e825a8fd989bd622da649c4` and `2da574623eb5c38576dbf3193b0f1cecabab2e84`, each had one client failure: `vfx::tests::vfx_pool_never_exceeds_512_and_leaves_replay_unchanged`. The fault is in the test and exists on `origin/main`. It compares the particles of two apps whose seed uses the player's entity, and systems starting in parallel under load could give the two players different entities. With six copies on two cores it failed 66 of 120 runs built from `origin/main` and 56 of 120 from this branch. The two apps now start on one thread and the test checks that the entities match. With that it passed 36 of 36 under the same load. The first of those runs also found two locale test totals that the new civics keys had made stale. They are corrected.

## Callers checked

- Craft buttons: `on_step_press` records the press, `track_presses` renews or drops it each frame, and `on_step_click` → `step_target` → `QueuedIntent` → `RegionIntent` submits it. `handle_buttons` only colors the buttons. `online_craft_uses_replicated_previews_station_and_single_gameplay_clicks` accepts ticks 50, 100, 101 and refuses 50, 1, 51 and 50, 100, 60, 101. `a_held_start_press_submits_only_the_recipe_it_began_with` covers the recipe.
- `Voices::play_effect` → `Voices::limit` → sink volume: `concurrent_effects_never_sum_past_full_scale`.
- `optimize_meshes.py` comparison: `test_metadata_types_and_cameras_are_preserved`.
- `links` → `ZoneServer::admit` → refused link closed, then a later handshake with the same client id: `tests/seat_recovery.rs`, `tests/seat_revocation.rs`.
- UDP socket → link for a new address → `discard_unclaimed_udp`: `tests/udp.rs`.

## Performance

Seven alternating rounds of `origin/main` and this branch, release profile, same lockfile, same host. The base copy got the same profile tests and no other change. The branch binaries were built before the last test-only edits, from the same runtime source. Each cell is the median of the seven runs, with the lowest and highest in brackets for p50. Only CPU time is measured.

| Operation | p50 µs before | p50 µs after | p95 µs before → after | Allocations before → after |
|---|---|---|---|---|
| Solo, panels closed: headless frame | 143.3 (135.1–157.0) | 152.0 (137.0–234.6) | 310.5 → 317.6 | 2.6 → 2.6 |
| Online, panels closed: headless frame | 422.5 (406.4–561.9) | 486.2 (416.9–510.3) | 589.2 → 668.7 | 103.3 → 103.3 |
| Online, civics open: headless frame | 438.3 (423.5–599.8) | 419.8 (404.2–523.9) | 624.8 → 566.9 | 103.4 → 103.4 |
| Online, plots open: headless frame | 426.3 (407.0–550.9) | 413.4 (398.4–626.6) | 601.7 → 528.8 | 103.3 → 103.4 |
| Solo, panels closed: panel systems | 1.3 (1.2–1.5) | 1.6 (1.5–4.0) | 3.1 → 4.4 | 0 → 0 |
| Online, panels closed: panel systems | 4.7 (4.2–6.4) | 6.1 (5.1–6.9) | 7.8 → 10.5 | 0 → 0 |
| Online, civics open: panel systems | 5.4 (4.4–6.9) | 5.2 (5.0–6.5) | 8.7 → 8.2 | 0 → 0 |
| Online, plots open: panel systems | 4.8 (4.5–6.1) | 5.1 (4.9–8.5) | 7.4 → 7.8 | 0 → 0 |
| Sound mixer frame, idle | 6.1 (5.9–10.3) | 6.2 (5.8–6.7) | 6.2 → 6.6 | 0 → 0 |
| Sound mixer frame, effects playing | 6.2 (6.0–6.5) | 6.3 (5.9–6.9) | 6.6 → 7.4 | 0 → 0 |
| Music mix, 10 ms of audio, steady | 88.6 (86.5–136.9) | 87.7 (85.2–136.5) | 123.6 → 107.7 | 0 → 0 |
| Music mix, 10 ms of audio, gain moving | 86.6 (84.9–132.5) | 84.8 (79.3–91.8) | 118.3 → 103.6 | 0 → 0 |
| Server update, 4 seats, 22 views | 76.9 (74.8–102.3) | 75.2 (71.4–85.1) | 129.2 → 115.7 | 36.11 → 36.11 |
| Server update, 16 seats, 223 views | 333.2 (288.7–439.0) | 301.5 (287.5–322.8) | 616.2 → 524.8 | 147.03 → 147.03 |
| Clip synthesis at startup, once | 208 084 (202 727–261 708) | 216 783 (199 613–298 496) | not used, 8 samples | 11 065 → 11 198 |

- The panel systems cost up to 1.4 µs more per frame at the median. Every other p50 difference is smaller than the spread between runs, so these numbers show neither a speedup nor a slowdown there.
- Allocations per frame are unchanged. The remaining online and server ones were there before and are not removed here. The gate's zero-allocation target is met for the panel, sound and music rows, not for a whole online frame or server update.
- The frame rows compare different work online: the base panels did not show connected state.
- The server rows use an in-process link. They do not time `discard_unclaimed_udp` against live UDP links or a flood of datagrams. A held craft press is not timed on its own.
- **GPU frame time is not measured.** The 1080p p50 and p95 against the 16.6 ms budget remain open, and the [backlog](../BACKLOG.md) has an item for them. The performance gate is therefore only partly met.

Commands, run from each side's release build:

- `cargo test --release --locked -p elnath_client --bins profile_ -- --ignored --nocapture --test-threads=1` (filters `profile_frames` and `profile_mix`)
- `cargo test --release --locked -p elnath_net --test net_perf profile_net -- --ignored --nocapture --test-threads=1`

## Good coding practices

Clippy passes with warnings denied. The panels still submit through the one intent queue, and the simulation remains the only authority. No dependency was added.

## Limitations

- CPU-only headless tests. No GPU run, playtest or listening test.
- A refused or revoked UDP client is not told why, waits for its 3 s timeout, and cannot retry with the same client id before then.
- The effects budget leaves out the score, ambience and dialogue. The final device mix is not measured.
- Nothing in the desktop creates `EncounterAudio` or sends crafting and wildlife `Feedback` yet, so players will not hear the combat music or any of the ten new clips.
- Online plots show dashes for sites and reach, combat has no training-spirit HP or phase, and the civics investigation shortcut is off online. These need a protocol change.
- gltfpack and Sculta were tested with stand-ins, and glTF-Validator was unavailable. A real gltfpack run may drop mesh names, and the comparison would then refuse its output.
- The live PostgreSQL tests need `ELNATH_DATABASE_URL` and did not run.
