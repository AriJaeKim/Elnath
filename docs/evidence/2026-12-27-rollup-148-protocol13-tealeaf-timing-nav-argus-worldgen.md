# Rollup PR #148: World Identity, Tea Leaves, Avatar Timing, Navigation, Live Inspection and Resource Repair

- Date: 2026-12-27 JST
- Tested commit: `0074f0715121662c2b7a34864007100c9ff80265`. The following commit updates only this evidence file.
- Base: `origin/main` at `c46de5cffef35de37b8e57c448a314f3f9593fca`. The previous draft head was `09f74862f7f6365f8f81fabb9e1641b96195377b`.
- Review: the previous draft advised removing recovery files when a later checkpoint lost its atlas. Independent review of the revised head remains open.
- Host: Windows 11 x86_64, 16 logical CPUs, headless. Sequential Cargo commands with `RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. The Python checks ran alongside Rust verification.

## Merged slices

Each branch was merged `--no-ff` in this order.

| Slice | Commit | Evidence |
|---|---|---|
| 148-A, Protocol 13, world fence and tea leaves | `90573e30660b156280083458e44a9ef9f6d778b5` | [file](2026-12-27-net-148a-protocol13-worldfence-tealeaf.md) |
| 148-B, stable avatar timing | `5e831d3f0a1a0aa5926a5a0b46a5ece3857122e5` | [file](2026-12-26-client-148b-stable-avatar-timing.md) |
| 148-C, wide-actor navigation | `5c9a9c4c8b4b3685256be225195215db946163f3` | [file](2026-12-26-worldgen-148c-wide-actor-nav.md) |
| 148-D, live Argus paging | `d68943e52ab3696f775867174fb246185335d4fb` | [file](2026-12-26-client-148d-live-argus-paging.md) |
| Polymath 2.1, reachable resources | `288b47d32d97ee1a0e0b6d833e72a90685d42ac0` | [file](2026-12-26-worldgen-resource-reachability-repair.md) |

`148-A` and `148-D` are **Live & Wired**. Desktop sign-in via `--connect` or `--token` sends no world fence. An issued token supplied through `--connect-token-file` can carry one. `148-B` changes the live avatars. `148-C` and Polymath 2.1 are **Opt-in APIs** with no runtime caller.

## Review fixes

### Missing atlas during a pending checkpoint

- Preserve `.mark` and `.seats`. Recover the matching atlas or use a fresh save path. Remove unused companions only if the world was never saved.
- `missing_atlas_during_a_later_checkpoint_preserves_recovery_history` failed on the old message. It interrupts generation 2 before the atlas rename and removes the old atlas. Startup refuses, leaves both companions byte-for-byte intact and creates no atlas. Restoring the matching atlas recovers generation 2 and its seat counters.

### Interrupted solo imports

- The two retry tests inject a failure after the pending mark is written and before the seat rename. The public `import_solo` retry keeps the intended world ID, generation and newest counters. A missing seat file is accepted only for a pending first import at generation 1. Changed atlas bytes, a different world and a gap in the history are refused.
- The third test interrupts a server checkpoint with the same atlas hash and next generation. The import refuses it and leaves the mark and seats unchanged. The `offline_import` flag adds 22 bytes only to pending import marks. Omitting false preserves existing sealed bytes.
- The real server test waits for the joined client's revision to be committed before stopping the writer. The catalog names `load_zone_with_fence` at all three server CLI call sites.

### Draft review follow-up

- A changed checkpoint first seals the target world ID, generation and atlas hash in `<save>.mark`. The seat rename commits a counter-only change. With different atlas bytes the seat file is staged first and the atlas rename commits the pair. Only then does the writer replace the pending mark with a committed one.
- `pending_commits_fence_both_replacement_orders_across_restarts` interrupts both paths after the intent, between data replacements where applicable, and after the commit before finalization. It checks refusal of the previous generation even with an explicit minimum, exact recovery without another increment, refusal after finalization, and deliberate `--restore-backup` under a fresh ID. A failed intent write leaves both data files untouched. A changed solo import with existing schema 2 history requires its matching mark.
- `load_zone` delegates to `load_zone_with_fence`. Both check the fence before returning a save that `enable_zone_saves` can consume. `server_checkpoints_on_ticks_and_exit_and_refuses_damaged_files` attempts library startup from an older pair with and without its mark.
- The process tests retry transient reads and check the committed mark against the newest seat checkpoint and atlas hash before killing the writer. The Python CI job now has ten minutes. The feature catalog, PostgreSQL startup and restore guidance, and inspection help reflect the actual callers and time limits.

### Earlier integration fixes

The following fixes landed in `7c361c790aee7d16f6004593826efb8411338088`.

| Finding | Fix | Check |
|---|---|---|
| 148-A P1: the checkpoint made at startup raised a restored backup from generation 9 to 10, so it passed a client's fence at 10 | The newest committed generation is kept in `<save>.mark`. An atlas and seat file older than their mark are refused. A save whose mark is missing needs `--min-generation` or `--restore-backup`. A checkpoint that changes nothing no longer raises the generation | `a_restored_backup_is_refused_until_it_becomes_a_new_world` runs the real server and puts back a pair one generation old: refused without flags, with a fence, and without its mark |
| 148-A P2: after a failed commit, two checkpoints with the same atlas bytes could not be told apart | An atlas already on disk is committed once, with its newest seat counters | `an_atlas_already_on_disk_is_committed_once_with_its_newest_numbers` |
| 148-A P2: a refused start could already have migrated PostgreSQL | The database is opened after the save, its fence, the options and every key file are accepted | `a_start_refused_for_its_save_or_keys_never_connects_to_postgres` watches the database port |
| 148-A P2: the desktop keeps no world between runs | Documented in the [feature catalog](../FEATURE_CATALOG.md#world-identity) and under Limitations. No code change | Reading the callers |
| 148-A P3: an offline restore whose directory sync failed looked like it had not happened | It reports the new revision and that the commit did not finish | `an_offline_commit_whose_directory_sync_fails_says_that_it_happened`, `a_failed_mark_reports_a_commit_that_happened` |
| 148-D P2: `host=` and `hostname=` values were shown unless the name looked like a PC name | The value of every explicit host field is hidden | `redaction_hides_every_explicit_host_field_whatever_the_name` |
| 148-D P2: a slow reader could hold the only slot for ever | 30 s to send a command, 10 s to take a response and 120 s per connection | `a_trickling_reader_loses_the_only_slot_at_each_deadline` |
| Polymath 2.1 P2: a dry, steep wilderness center has no nav component | The repair follows gentle steps to the first walkable ground. If there is none, the error is "Actor spawn is cut off by steep ground or water" | `a_dry_steep_centre_uses_the_ground_its_gentle_steps_reach` |
| Polymath 2.1 P2: no before/after timings, and the invariant test shared the repair's own component | Timings are below. The sweep now also counts the spawn's materials without the repair code | `reachable_generation_changes_only_the_thirteen_missing_ore_regions` |
| PR #147 P3: `optimize_meshes.py` treated `extras: null` as an absent field | Only present keys are compared | `test_an_explicit_null_is_not_an_absent_field` |

Other integration changes:

- The playtest packager refuses `.mark` files.
- The locale test totals include 148-A's five tea leaf keys per language.
- `restart_gift.rs` now models a stop before the checkpoint begins by putting all three files back. The deterministic unit test above covers interruptions between replacements.
- The [systems list](../SYSTEMS.md), feature catalog, [backlog](../BACKLOG.md), tool ruleset, README, reference sheet and architecture map are refreshed for Protocol 13 and all five slices. The save compatibility audit, which failed in 148-A, passes again.

An earlier full run, before the integration commit, had three failures. One was a fault in the new host redaction, which hid the word after an address such as `::`. The other two were tests: the crash simulation above and a wrong expected error text. All are fixed in the tested commit.

## Commands

### Offline recovery follow-up

These checks ran on `0074f0715121662c2b7a34864007100c9ff80265`. This pass covered the network crate and the repository checks below. The earlier workspace results remain separate.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass | 0 | 0 |
| `cargo test -p elnath_net --all-targets` | 247 | 0 | 12 ignored (8 live PostgreSQL, 3 release profiles, 1 soak) |
| `python -I -B tools/generate_architecture_map.py --check` | current | 0 | 0 |
| `python -I -B tools/audit_save_compat.py` | protocol 13 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates | 0 | 0 |
| `git diff --check` and `git diff --check origin/main..HEAD` | pass | 0 | 0 |

### Earlier workspace run on Windows 11, 8 logical CPUs

The following checks ran on `c2946ef5bbe3f754750c3152e768c6c3ac0c7967`. The focused runs overlap the workspace total.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_net --all-targets` | 243 | 0 | 12 ignored |
| `cargo test --locked -p elnath_client -- help` | 13 | 0 | 0 ignored, other names filtered |
| `cargo test --locked --workspace --no-fail-fast` | 1931 | 0 | 57 ignored |
| `cargo test --release --locked -p elnath_net --lib profile_checkpoint -- --ignored --nocapture` | 1 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 435 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json` | pass (exit 0; protocol 13) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The workspace ignores include Vulkan, live PostgreSQL, audio-device, profiling, sweep and soak tests. The checkpoint profile ran separately. Isolated Python used a temporary virtual environment with the installed Pillow 13.0.0 available for the texture tests. The first combined discovery run had one failure because another test had already imported Pillow. The revised test imports the generator, renders a brick sheet and decodes its PNG with Pillow unavailable. All 435 tests then passed in one process. The previous integration run covered the separate release worldgen sweep and region timings. Those unchanged release checks were not repeated.

## Callers checked

- `elnath_server --save` and `load_zone` both use `load_zone_with_fence`, `GenerationMark::read`, `SeatFile::open`, `ZoneSave::check_fence` and `ZoneSave::finish_pending`. Covered by `world_fence_process.rs`, `restart_gift_process.rs`, `persistence.rs` and seat unit tests.
- `enable_zone_saves` and `checkpoint_turn` → `Saves::write` → `SeatFile::commit`: `restart_gift.rs`, `checkpoint_failure.rs`, `net_perf.rs`.
- `--import-solo` and `--restore-backup` → `Offline::write` → the same commit: `seat_numbers.rs` tests, `restart_gift_process.rs`, `world_fence_process.rs`.
- `elnath_server` → `serving_app`, then `open_pg_world`: `transactional_persistence.rs`, both refused and accepted starts.
- Solo `--save` → `load_atlas`, `enable_saves`: writes neither the seat file nor the mark.
- Event log and `--inspect-live` → `redact`; `serve` → `Reader::poll`: `introspect` tests over loopback.
- `generate_reachable` and `RegionGenerator::generate_reachable` → `repair_resources`: tests only. `NavBake::bake_with_terrain_clearance`: tests only.
- `optimize_meshes.py` metadata comparison → `present`: `tools/test_optimize_meshes.py`.

## Performance

The region measurements below are from the earlier integration commit, using the median of three release runs. The revised server profile follows separately.

Region generation, 101 samples per run, from `cargo test --release --locked -p elnath_worldgen --test profile profile_reachable_generation -- --ignored --nocapture`:

| Region | Terrain cache | p50 ms `generate` → `generate_reachable` | p95 ms |
|---|---|---|---|
| Complete, seed 42 | no | 9.77 → 10.21 | 11.77 → 12.07 |
| Complete, seed 42 | yes | 1.59 → 1.89 | 2.07 → 2.42 |
| Repaired, seed 5625365687987180108 | no | 9.37 → 10.61 | 11.58 → 12.99 |
| Repaired, seed 5625365687987180108 | yes | 1.43 → 2.66 | 2.12 → 3.89 |

The client and server still call `generate`, so players pay none of this.

Server checkpoint on `c2946ef5bbe3f754750c3152e768c6c3ac0c7967`, 8 seats, 1674-byte atlas, one release run with 200 samples per case. `profile_checkpoint` alternates the cases in one process. This profile was not repeated for the offline retry.

| Checkpoint | p50 | p95 |
|---|---|---|
| Changed, without the mark | 2.807 ms | 4.286 ms |
| Changed, pending and committed marks | 6.153 ms | 7.541 ms |
| Unchanged, writes nothing | 0.011 ms | 0.014 ms |

- The two synced mark replacements added 3.346 ms at p50 in this run. The old single-mark measurement was 4.73 ms p50 and 7.08 ms p95 on a different run. The server checkpoints every 5 s, on exit and after some expedition turns on the tick thread. These timings cover only the checkpoint on this disk.
- Protocol 13 message sizes are in the 148-A evidence. Avatar timing and navigation costs are in the 148-B and 148-C evidence. They were not measured again here, and the whole server update was not compared with `origin/main`.
- **GPU frame time is not measured.** The performance gate is therefore only partly met.

## Good coding practices

Clippy passes with warnings denied. The simulation remains the only authority, and the solo save formats are unchanged. No dependency was added.

## Limitations

- **Not run: any GPU capture, human playtest, live PostgreSQL, WAN run or long soak.** Everything here is headless and CPU-only. Avatar breathing, blinks and tea leaf text still need a person to look at them.
- The mark detects an older backup only if the backup leaves the mark out. If someone restores all three files, only `--min-generation` or a client's fence can catch it. The README says not to back the mark up.
- Retry an interrupted `--import-solo` with its original atlas. Older marks without the import flag cannot authorize that retry. An interrupted server write with a mismatched pair requires operator recovery. If the first save never produced a valid pair, recover the missing files or use a fresh path. `--restore-backup` leaves PostgreSQL untouched, so restore the matching database or use a new schema.
- A schema 1 save has no mark and is accepted once without a fence, because it is older than both.
- The desktop sends no world fence with `--connect` or `--token`, so its sign-in accepts whichever world answers, including one restored from an older backup. The check inside a running client is in `resend`, which the desktop does not call. A backlog item tracks storing the last world.
- Protocol 12 clients and tokens are refused. Reissue tokens and update clients with the server.
- `--inspect-live` was tested over loopback without a renderer, an online session or a custom VRM. Any local process can read it while it is on. Redaction matches patterns, so unusual text can still get through.
- The 13 of 576 sampled regions without reachable ore still lack it in play. Switching to `generate_reachable` changes region digests and needs a generator version.
- The wide-actor bake has no runtime caller, stops at region borders and can close a narrow bridge.
