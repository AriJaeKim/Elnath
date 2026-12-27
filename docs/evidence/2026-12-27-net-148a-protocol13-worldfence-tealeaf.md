# Protocol 13 world identity and rollback fencing, tea leaf harvests and the owner tick overflow fix (Slice 148-A)

- Date: 2026-12-27 JST
- Tested commit: `00e890e3393b09de7ede286fb8c6f973593138b3`
- Base: `origin/main` at `c46de5cffef35de37b8e57c448a314f3f9593fca`
- Host: Windows 11 x86_64, Intel Core i7-11370H, headless, unoptimized test profile (`CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=2`)

## Summary of changes

1. **Protocol 13.** `PROTOCOL_ID` is `0x454C_4E41_5448_000D`. Netcode user data keeps bytes `[0..98]`, then carries `expected_world_id` in `[98..114]` and `min_world_generation` (little endian) in `[114..122]`. Bytes `[122..256]` must be zero. `ZoneStamp` and `OwnerState` carry the zone's `world_id` and `world_generation`.
2. **World identity and rollback fencing.** Seat file schema 2 stores a random `WorldInstanceId` and a generation that rises with each commit. Schema 1 files are still read, and the first commit upgrades them. The server refuses a connection fenced to another world or a later generation than it holds. The client will not resend a pending submission to another world or to one older than when it was sent. A restored backup is refused until `elnath_server --restore-backup --save <path>` accepts it as a new world. `--world-id` and `--min-generation` fence saves and issued connect tokens.
3. **Overflow fix.** `OwnerTickAck::apply` compares squared distance in `u128` from `abs_diff`. Movement interpolation is computed in a wider type and saturates on write.
4. **`TeaLeaf G4`.** Raw material discriminant 7. Harvesting a ripe plot yields one graded leaf and one Foraging experience, and a full pack refuses the harvest. Dialogue, the HUD material counts and the plots panel name it in English and Japanese.
5. **UDP test.** `tests/udp.rs` holds all four sockets until its assertion finishes.

No dependency was added and `Cargo.lock` gained no crate. The solo Atlas and Region save schemas are unchanged.

### Measured sizes (`net_perf` pins)

| Payload | Protocol 12 | Protocol 13 |
|---|---|---|
| `Submit` | 147 B | 147 B |
| `ZoneStamp` + `Pose` + `Who` | 120 B | 142 B |
| Eight `OwnerState` values | 1384 B | 1560 B |
| Atlas file | 3980 B | 3980 B, same hash |
| Seat file | 464 B | 540 B |

`ZoneStamp` is resent each tick. Its world fields cost 17 to 26 B depending on the generation's varint length; the pin uses generation 2^40.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_core -- --test-threads=2` | 113 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test plots --test living_seam --test crafting --test civics --test market --test atlas -- --test-threads=2` | 70 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_net --all-targets -- --test-threads=2` | 237 | 0 | 11: 8 need a live PostgreSQL (`ELNATH_DATABASE_URL`), 2 are release timing profiles, 1 is the sustained loss soak |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- dialogue:: hand_pose:: hud:: live:: online:: panels::plots:: --test-threads=2` | 153 | 0 | 1: `live::profile::profile_frames`, a release timing profile |
| `cargo clippy --locked -j 2 -p elnath_core -p elnath_sim -p elnath_net -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json` | both save fixtures | **fail (exit 1)**: 4 errors, all in `docs/SYSTEMS.md` | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_save_compat.py"` | 12 | **2** | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | **fail (exit 1)**: map is stale | 0 |
| `git diff --check HEAD~1 HEAD` | pass (exit 0) | 0 | 0 |

The three failures come from documents this slice was told not to edit.

- `docs/SYSTEMS.md` still names protocol 12. The audit reports the wire protocol version, the seat format's protocol, the highest protocol mentioned and the literal `0x454C_4E41_5448_000C`.
- `test_check_repo_passes_on_real_codebase` and `test_combined_check_repo_and_save_json_passes` run that same repository audit.
- `docs/ARCHITECTURE_MAP.md` needs regenerating.

The rollup must update both documents and rerun these three commands.

## Callers checked

- **Handshake and tokens:** `protocol_12_token_and_handshake_are_refused_by_protocol_13_server`, `the_world_fence_follows_an_unchanged_prefix`, `a_zone_refuses_links_fenced_to_another_world_or_a_later_generation`, `private_netcode_login.rs`.
- **Seat file and restore:** `generations_count_commits_and_are_never_reused`, `a_schema_1_file_is_read_unchanged_and_upgraded_by_the_first_commit`, `a_backup_is_fenced_until_it_is_restored_as_a_new_world`, `solo_import_keeps_the_newest_counters_for_all_seats_and_refuses_invalid_history`.
- **`elnath_server` binary:** `a_restored_backup_is_refused_until_it_becomes_a_new_world` runs the real process, restores a backup and checks the printed refusal. `a_world_fence_applies_to_saves_and_connect_tokens_only` and `backup_restore_requires_only_a_save_path` cover the flags.
- **Client resend:** the resend test in `client.rs` covers another world, an older generation and a later one.
- **Movement:** `owner_tick_ack_across_the_whole_i32_range_does_not_panic` uses `[i32::MIN, 0, i32::MIN]`. `the_widest_positions_neither_overflow_nor_leave_the_i32_range` covers interpolation.
- **Tea leaf:** `tea_leaf_is_an_appended_raw_kind_that_the_ground_never_yields`, `a_harvest_yields_one_graded_leaf_and_shade_grades_it_higher`, `a_tea_leaf_commission_is_posted_and_pays_one_gifted_leaf`, `material_counts_name_tea_only_once_some_is_held`, `plots_panel_renders_planted_owner_cultivar_stage_and_metrics_in_both_locales`.

## Performance and good coding practices pass

- **Domain tools:** the slice extends the existing Lightyear and replicon wire types, the seat file and the plots simulation. It adds no parallel implementation.
- **Performance:** the server checks the fence once per connection, and the client reads the replicated zone stamps to follow the generation. The recurring cost is the 17 to 26 B per `ZoneStamp` above. The release timing profiles were not run, so no frame or tick time is claimed.
- **Coding practices:** clippy passes with warnings denied. New refusals are typed (`WrongWorld`, `StaleWorld`). The atlas rename remains the commit point.
- **Independent blind review:** not done in this slice.

## Limitations

- No GPU run and no human playtest. The plots panel, HUD and dialogue were checked by headless tests only.
- The live PostgreSQL tests, the sustained loss soak and the release timing profiles were not run.
- `docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md` and `docs/BACKLOG.md` are left for the rollup.
- A zone without a save gets a new world id each start and stays at generation 0.
- A failed commit uses up a generation, so generations can skip values.
- `--import-solo` cannot tell an old backup from solo progress. Use `--restore-backup` for a backup.
- `OwnerState` holds the world fields from its first sync. `ZoneStamp` holds the live value.
- A tea leaf notice can be posted and paid in the simulation, but the civics panel has no preset for one. Barter offers that ask for a tea leaf are refused with the existing "Choose a different raw material" message.
- A recording made before this change that includes a tea harvest may fail replay, because the harvest now yields an item.
