# Rollup PR #148: World Identity, Tea Leaves, Avatar Timing, Navigation, Live Inspection and Resource Repair

- Date: 2026-12-27 JST
- Tested commit: `7c361c790aee7d16f6004593826efb8411338088`, the integration commit. The commit after it adds only this file.
- Reviewed: each slice was reviewed on its own branch. The integration commit has not been reviewed yet.
- Base: `origin/main` at `c46de5cffef35de37b8e57c448a314f3f9593fca`
- Host: Windows 11 x86_64, 8 logical CPUs, headless, no GPU run. Tests used the debug/test profile and the timings below the release profile. Cargo used `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=2`, except that the release timing builds used four jobs. Formatting, clippy and the test build ran one after another, beside the Python tests. Then three test runs of two threads each ran together.

## Merged slices

Each branch was merged `--no-ff` in this order.

| Slice | Commit | Evidence |
|---|---|---|
| 148-A, Protocol 13, world fence and tea leaves | `90573e30660b156280083458e44a9ef9f6d778b5` | [file](2026-12-27-net-148a-protocol13-worldfence-tealeaf.md) |
| 148-B, stable avatar timing | `5e831d3f0a1a0aa5926a5a0b46a5ece3857122e5` | [file](2026-12-26-client-148b-stable-avatar-timing.md) |
| 148-C, wide-actor navigation | `5c9a9c4c8b4b3685256be225195215db946163f3` | [file](2026-12-26-worldgen-148c-wide-actor-nav.md) |
| 148-D, live Argus paging | `d68943e52ab3696f775867174fb246185335d4fb` | [file](2026-12-26-client-148d-live-argus-paging.md) |
| Polymath 2.1, reachable resources | `288b47d32d97ee1a0e0b6d833e72a90685d42ac0` | [file](2026-12-26-worldgen-resource-reachability-repair.md) |

`148-A` and `148-D` are **Live & Wired**, except that the desktop sends no world fence. `148-B` changes the live avatars. `148-C` and Polymath 2.1 are **Opt-in APIs** with no runtime caller.

## Review fixes

All of these are in the integration commit.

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
- `restart_gift.rs` simulates a crash between the seat file and the atlas. It now puts back the mark from that moment too, because the server raises it only after the atlas.
- The [systems list](../SYSTEMS.md), feature catalog, [backlog](../BACKLOG.md), tool ruleset, README, reference sheet and architecture map are refreshed for Protocol 13 and all five slices. The save compatibility audit, which failed in 148-A, passes again.

An earlier full run, before the integration commit, had three failures. One was a fault in the new host redaction, which hid the word after an address such as `::`. The other two were tests: the crash simulation above and a wrong expected error text. All are fixed in the tested commit.

## Commands

All of these ran on exactly `7c361c790aee7d16f6004593826efb8411338088` with a clean tree.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| Rust workspace tests, all five crates | 1930 | 0 | 57 `#[ignore]` |
| part: `elnath_core` | 113 | 0 | 0 |
| part: `elnath_worldgen` | 81 | 0 | 4 |
| part: `elnath_sim` | 512 | 0 | 17 |
| part: `elnath_net` | 242 | 0 | 12 |
| part: `elnath_client` | 982 | 0 | 24 |
| `cargo test --locked --workspace --doc` | pass (exit 0; there are no doc tests) | 0 | 0 |
| `cargo test --release --locked -p elnath_sim --test worldgen_invariants reachable_generation_changes_only_the_thirteen_missing_ore_regions -- --ignored --nocapture` | 1 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p <file>`, one process for each of 25 `test_*.py` files | 435 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json` | pass (exit 0; protocol 13) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 11 shaders) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

The Rust tests were split into three commands that together cover every target once:

- `cargo test --locked --workspace --no-fail-fast --bin elnath_client -- secondary:: locomotion:: motion_qa:: framing::`
- the same command with those four names after `--skip`
- `cargo test --locked --workspace --no-fail-fast --lib --bin elnath_cli --bin elnath_server --bin elnath --bin elnath_journal --bin elnath_worldgen --test '*'`

The ignored tests are 17 that need Vulkan, 8 that need a live PostgreSQL, 1 that needs an audio device, and 31 timing profiles, long sweeps and soaks. Three of those 31 ran separately in the release profile: the sweep above and the two profiles below.

`tools/test_textures.py` needs Pillow, which `python -I` hides on this host, so that one file ran without `-I`.

## Callers checked

- `elnath_server --save` → `load_zone` → `GenerationMark::read`, `SeatFile::open` → `ZoneSave::check_fence`: `world_fence_process.rs`, `restart_gift_process.rs`.
- `enable_zone_saves` and `checkpoint_turn` → `Saves::write` → `SeatFile::commit`: `restart_gift.rs`, `checkpoint_failure.rs`, `net_perf.rs`.
- `--import-solo` and `--restore-backup` → `Offline::write` → the same commit: `seat_numbers.rs` tests, `restart_gift_process.rs`, `world_fence_process.rs`.
- `elnath_server` → `serving_app`, then `open_pg_world`: `transactional_persistence.rs`, both refused and accepted starts.
- Solo `--save` → `load_atlas`, `enable_saves`: writes neither the seat file nor the mark.
- Event log and `--inspect-live` → `redact`; `serve` → `Reader::poll`: `introspect` tests over loopback.
- `generate_reachable` and `RegionGenerator::generate_reachable` → `repair_resources`: tests only. `NavBake::bake_with_terrain_clearance`: tests only.
- `optimize_meshes.py` metadata comparison → `present`: `tools/test_optimize_meshes.py`.

## Performance

Release profile, three runs, nothing else started by this work running. Each cell is the median of the three. "Before" and "after" alternate inside one process, so host noise falls on both.

Region generation, 101 samples per run, from `cargo test --release --locked -p elnath_worldgen --test profile profile_reachable_generation -- --ignored --nocapture`:

| Region | Terrain cache | p50 ms `generate` → `generate_reachable` | p95 ms |
|---|---|---|---|
| Complete, seed 42 | no | 9.77 → 10.21 | 11.77 → 12.07 |
| Complete, seed 42 | yes | 1.59 → 1.89 | 2.07 → 2.42 |
| Repaired, seed 5625365687987180108 | no | 9.37 → 10.61 | 11.58 → 12.99 |
| Repaired, seed 5625365687987180108 | yes | 1.43 → 2.66 | 2.12 → 3.89 |

The client and server still call `generate`, so players pay none of this.

Server checkpoint, 8 seats, 1674-byte atlas, 200 samples per run, from `cargo test --release --locked -p elnath_net --lib profile_checkpoint -- --ignored --nocapture`:

| Checkpoint | p50 | p95 |
|---|---|---|
| Changed, without the mark | 3.08 ms | 4.45 ms |
| Changed, with the mark | 4.73 ms | 7.08 ms |
| Unchanged, writes nothing | 0.012 ms | 0.014 ms |

- The mark is one more synced file and rename, about 1.7 ms here. The server makes a checkpoint every 5 s, and on exit and after some expedition turns, on the thread that runs the 60 Hz tick. It fits the 16.7 ms tick on this disk. A slower disk was not measured.
- An unchanged checkpoint used to write both files. It now writes nothing.
- Protocol 13 message sizes are in the 148-A evidence. Avatar timing and navigation costs are in the 148-B and 148-C evidence. They were not measured again here, and the whole server update was not compared with `origin/main`.
- **GPU frame time is not measured.** The performance gate is therefore only partly met.

## Good coding practices

Clippy passes with warnings denied. The simulation remains the only authority, and the solo save formats are unchanged. No dependency was added.

## Limitations

- **Not run: any GPU capture, human playtest, live PostgreSQL, WAN run or long soak.** Everything here is headless and CPU-only. Avatar breathing, blinks and tea leaf text still need a person to look at them.
- The mark detects an older backup only if the backup leaves the mark out. If someone restores all three files, only `--min-generation` or a client's fence can catch it. The README says not to back the mark up.
- A crash after a commit and before its mark leaves the mark one generation behind until the next start. A backup of exactly that previous generation, restored in between, would be accepted.
- A schema 1 save has no mark and is accepted once without a fence, because it is older than both.
- The desktop sends no world fence with `--connect` or `--token`, so its sign-in accepts whichever world answers, including one restored from an older backup. The check inside a running client is in `resend`, which the desktop does not call. A backlog item tracks storing the last world.
- Protocol 12 clients and tokens are refused. Reissue tokens and update clients with the server.
- `--inspect-live` was tested over loopback without a renderer, an online session or a custom VRM. Any local process can read it while it is on. Redaction matches patterns, so unusual text can still get through.
- The 13 of 576 sampled regions without reachable ore still lack it in play. Switching to `generate_reachable` changes region digests and needs a generator version.
- The wide-actor bake has no runtime caller, stops at region borders and can close a narrow bridge.
