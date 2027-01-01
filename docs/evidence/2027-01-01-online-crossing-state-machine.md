# Online crossing state machine hardening, 2027-01-01 JST

Code commit `4b92d260f6df32a0d416f2fd029157360a8db888` on `757f594fc7a27440a85d1a4f3c806a03b294239d`. Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_BUILD_RUSTC_WRAPPER=""` (disabled host `sccache` wrapper after transient Windows socket-bind race `os error 10048`).

## Verification

| Command | Result |
| --- | --- |
| `cargo fmt --check` | Exit 0, no output |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 0, `docs/ARCHITECTURE_MAP.md is current` |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | Exit 0, 0 warnings (27.91s) |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | Exit 0, 0 warnings (44.51s) |
| `cargo test -p elnath_client --bin elnath_client online -- --test-threads=2` | Exit 0, 15 passed, 0 failed, 0 ignored, 1,605 filtered out (17.11s) |
| `cargo test -p elnath_net -- --test-threads=2` | Exit 0, 291 passed, 0 failed, 12 ignored across 33 test result lines |

Note: `elnath_client` is a binary-only crate (no `lib` target), so `--bin elnath_client online` runs the `online` module unit tests and panel online tests. `Cargo.lock` and `PROTOCOL_ID` (`0x454C_4E41_5448_000E`, Protocol 14) are unchanged.

## Coverage and limits

- **Client ledger crossing validation (`crates/elnath_net/src/client.rs`)**: `Owner::apply_ledger_delta` enforces exact `(region_epoch + 1) & 0x07` progression on `REGION` deltas, requires `Some(Some(next_region))` with matching `seed` and `next_region != current`, rejects stale-epoch or future-epoch non-crossing deltas before mutating `OwnerState` or `settled`, and checks monotonic crossing freshness against `Owner::last_ordered_ack` plus `settled`. `Owner::last_ordered_ack` is refreshed on every accepted `Ordered` ledger delta and every `Ordered`-channel `OwnerTickAck` (including `OWNER_KEEPALIVE_TICKS = 16_384` keepalives via `Owner::apply_ordered_tick_ack`), so genuine crossings after >32,768-tick dwells succeed while 8-crossing 3-bit epoch-wrap replays are rejected within the Protocol 14 16-bit wrapping tick / 32-bit wrapping seq envelope without altering the wire format. Covered by `duplicate_stale_and_invalid_crossing_deltas_are_rejected_without_mutation`, `replayed_crossing_after_eight_crossings_epoch_wrap_is_rejected`, and `genuine_crossing_after_long_keepalive_dwell_past_half_range_is_accepted` alongside `movement_and_crossing_converge_in_either_order` and `pending_movement_is_scoped_to_the_next_epoch_and_link`.
- **Server crossing & reconnect (`crates/elnath_net/src/server.rs`)**: `ZoneServer::step` clears prior-region `Seat::help` on successful crossings; `Seat::update_owner` reconciles `ledger_dirty::SKILLS` alongside `ledger_dirty::REGION` even when a walk hold stays active; `ZoneServer::seat` places any retained body at the post-crossing `(region, at)` before subscribing AOI rooms. Covered by `crossing_clears_help_reconciles_skills_and_advances_epoch_without_duplicates` (setting `stale_help` *after* `accept_submission` so `ZoneServer::step` performs the clear), `reconnect_after_crossing_seats_in_new_region_and_blocks_replayed_seq`, `refused_border_crossing_preserves_region_epoch_and_clears_hold`, and `reseating_with_retained_body_moves_body_and_aoi_to_post_crossing_region`.
- **Desktop online crossing state machine (`crates/elnath_client/src/online.rs`, `crates/elnath_client/src/main.rs`)**: `Snapshot::read` checks `ZoneStamp::world_id == OwnerState::world_id` and `ZoneStamp::world_generation >= OwnerState::world_generation` and stores live `ZoneStamp::world_generation` on `Snapshot`; `online::receive` applies same-tick `world_generation` advances; `Snapshot::accepts` rejects stale ticks, cross-world/slot/seed transitions, regressed live stamp or owner generations, same-tick `seq`/`remaining` regressions on both same-region updates and crossings, duplicate same-tick crossings, and out-of-bounds multi-region jumps (`> dt_ticks + 1`); `Connection` initializes `seq`/`sent_tick` from the initial/reconnected `Snapshot`; `Presentation` binds `Prediction` and `RemotePoses` to a `RegionId`, clears remote history on mismatch, and snaps translation on the first frame of a new region without rotating the player from the local-coordinate wrap; `send`, `present`, and `sync_avatars` guard against mismatched regions. Covered by 7 `online::tests::*` unit tests, including `receive_records_last_crossing_tick_and_blocks_duplicate_same_tick_flip`, `receive_records_same_tick_world_generation_advance_and_rejects_rollback`, and `presentation_reset_is_atomic_and_preserves_facing_across_crossing` (using the production `Presentation::new` reset path).
- **Not tested in this run**: The 12 ignored `elnath_net` tests (live PostgreSQL, timing profiles, WAN soak), the remaining 1,605 non-`online` `elnath_client` unit tests, hidden Vulkan GPU runs, and human playtesting.

## Selected test output

```text
test client::tests::duplicate_stale_and_invalid_crossing_deltas_are_rejected_without_mutation ... ok
test client::tests::genuine_crossing_after_long_keepalive_dwell_past_half_range_is_accepted ... ok
test client::tests::replayed_crossing_after_eight_crossings_epoch_wrap_is_rejected ... ok
test server::tests::crossing_clears_help_reconciles_skills_and_advances_epoch_without_duplicates ... ok
test server::tests::reconnect_after_crossing_seats_in_new_region_and_blocks_replayed_seq ... ok
test server::tests::refused_border_crossing_preserves_region_epoch_and_clears_hold ... ok
test server::tests::reseating_with_retained_body_moves_body_and_aoi_to_post_crossing_region ... ok
test online::tests::attach_preserves_persisted_seq_and_tick_after_crossing_reconnect ... ok
test online::tests::presentation_reset_is_atomic_and_preserves_facing_across_crossing ... ok
test online::tests::receive_records_last_crossing_tick_and_blocks_duplicate_same_tick_flip ... ok
test online::tests::receive_records_same_tick_world_generation_advance_and_rejects_rollback ... ok
test online::tests::snapshot_accepts_rejects_invalid_out_of_bounds_region_jumps ... ok
test online::tests::snapshot_accepts_rejects_stale_out_of_order_and_duplicate_crossings ... ok
test online::tests::snapshot_read_rejects_mismatched_stamp_and_owner_world_id ... ok
```
