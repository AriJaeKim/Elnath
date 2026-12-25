# Live-Wiring Slice N0: Net Seam (Protocol 12)

- Date: 2026-12-26 JST
- Tested commit: `8f8d2b808708ee4a8630a91deb5cb6304f23eb09`
- Base: `feat/wire-s0-sim-seam` at `a83ecfdee72ab031c1b2eeb06fb153bf6af81358`
- Host: Windows x86_64, CPU, debug test profile (headless, no GPU)

## Commands

Cargo ran with `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_TEST_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_net -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_net` | 214 | 0 | 11 (`#[ignore]`: 2 release timing profiles, 8 live PostgreSQL checks that need `ELNATH_DATABASE_URL`, 1 WAN soak of two simulated minutes) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- online:: live:: --test-threads=4` | 44 | 0 | 0 (713 filtered out; all 44 are `live::`, no test path matches `online::`) |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/feat/wire-s0-sim-seam..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | - | fail (exit 1) | 0; documentation only, see below |
| `python -I -B tools/test_audit_save_compat.py` | 12 | 2 | 0; same cause, see below |

- The `elnath_net` suite was built with `cargo test --locked -j 2 -p elnath_net --no-run`. Its 31 test executables were then run directly, up to four at a time with `--test-threads=4`. The crate has no doc tests.
- The client command was run as two commands at the same time, one per filter.
- The other 713 client binary tests ran on `58bdfe711d5c1fdec41afcb9623e76ae99fc4255`: 707 passed, 0 failed, 6 ignored (3 release benchmarks or profiles, 2 that need Vulkan and a bundled VRM, 1 that needs an audio output). The tested commit differs from it only in two test functions, in `seat_recovery.rs` and `live.rs`.

### Save compatibility audit

`audit_save_compat.py --check-repo` accepts the code at protocol 12 (`0x454C4E415448000C`) with every schema number unchanged. It fails on five documentation mentions that belong to the integrator rollup:

- `README.md: protocol version mismatch (found protocol 11, expected 12)`
- `docs/SYSTEMS.md: protocol version mismatch (found protocol 11, expected 12)`
- `docs/SYSTEMS.md: SeatToken layout names protocol 11, expected 12`
- `docs/SYSTEMS.md: seat format names protocol 11, expected 12`
- `docs/SYSTEMS.md: highest mentioned protocol is 11, expected 12`

These also fail `test_check_repo_passes_on_real_codebase` and `test_combined_check_repo_and_save_json_passes`. Once the documents are updated, `tools/test_audit_save_compat.py:212-213` still pins `0x454C4E415448000B` and version 11 and must change too.

### Pins in `net_perf.rs`

Saved-file pins for `living_rev` 0 did not move: the store file, the atlas file (3980 B, `1d4e9917…`) and the seat file (464 B, `85e78bdf…`). The "generated" zone now starts from `Atlas::new`, because `load_zone` turns the living world on.

The `Submit` (147 B) and `ZoneStamp`/`Pose`/`Who` (120 B) wire pins did not move. These did:

| Wire pin | Before | After | Cause |
|---|---|---|---|
| `OwnerState` | 1040 B, `9d8fd7b6…` | 1344 B, `7184e4f4…` | `mastery` and `board` |
| Token user data | 18432 B, `d0ec4ac7…` | 18432 B, `825e65b3…` | `PROTOCOL_ID` |
| Revocation file | 27374 B, `1d372cf1…` | 27374 B, `b1a94b16…` | `PROTOCOL_ID` |
| Hamlet zone, client view | 969, `77157746…` | 969, `609d5913…` | hashes `OwnerState` |
| Generated zone, client view | 559, `a5fc9e2d…` | 559, `458834c9…` | hashes `OwnerState` |

## Callers checked

- **Protocol gate:** `protocol_11_token_and_handshake_are_refused_by_protocol_12_server`.
- **`Seat::update_owner` and `OwnerLedgerDelta::apply_ledger`:** `owner_update_matches_a_fresh_build_for_every_field` spoils each `OwnerState` field in turn and compares the client with a fresh build. Its exhaustive destructuring stops compiling when a field is added without a case.
- **Rate rule:** `craft_session_owner_updates_stay_at_or_below_10_hz` checks every one-second window and that a discrete event is sent at once. The existing `owner_tick_ack` size and egress tests pass with the same assertions and limits; one of them only gained `mastery: None, board: None` in a struct literal so that it compiles.
- **`Who::Wildlife`:** `a_wildlife_body_is_replicated_to_a_client_that_can_see_it` on the server, and `sync_avatars` in the client, which skips it.
- **`open_atlas` through `load_atlas` and `load_zone`:** `legacy_zone_save_opens_and_gains_living_rev_once`, plus the restart, recovery and persistence suites. The client binary and `elnath_server` both open worlds this way.
- **Positional encoding:** `mastery_wire.rs` round-trips `OwnerMastery`, `RegionBoard`, `OwnerLedgerDelta` and `OwnerState` through postcard.

Four existing tests outside the slice's original file list were changed, each approved by the slice owner:

- `convergence.rs`: an arm for `Who::Wildlife`.
- `bridge_state.rs`: the `PROTOCOL_ID` assertion.
- `seat_recovery.rs`: the replay starts from `load_atlas(None, …)`, as the server does, instead of `Atlas::new`.
- `live.rs`, `village_keys_gather_craft_gift_newest_and_replay`: the exact-bytes and digest checks now use a plain `Atlas::restore`, and a new check shows that `load_atlas` differs from it only by `enable_living()`.

## Performance & Good Coding Practices Pass

- **Performance:** `OwnerTickAck` stays at or below 24 B. Running craft counters cost at most 10 owner updates a second per seat. The region board is built once per region per tick and shared by the seats there. `owner_mastery()` clones the specialization for each seat on each tick; S0 is frozen, so that was left. No release timing profile was run, so CPU cost is not measured.
- **Good coding practices:** The living world is turned on in one place. The two new fields use the existing dirty-bit path. All 16 bits of `ledger_dirty` are now in use, so the next owner field needs a wider mask and another protocol version.

## Limitations

- Headless CPU tests only. No GPU run was made and no person played it.
- The server spawns no `Who::Wildlife` bodies yet: `WildlifeView` has no position. The replication test spawns the body itself. The client draws nothing for one.
- S0's stubs start no craft session, so the rate test injects a session through a resealed save and advances it itself.
- `RegionBoard` is sent on every change with no rate limit. A field that changes every tick, such as `WildlifeView::threat_level` once the wilds are live, would be sent at up to 60 Hz.
- `README.md`, `docs/SYSTEMS.md`, `docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md` and `docs/BACKLOG.md` were left to the integrator. The architecture map check was not run.
