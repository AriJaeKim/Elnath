# Wave Q1-D: Split `OwnerState` Egress, 60 s `DrainController` & IP/UUID Redaction (`P44`, `P54`, `P100`)

- Date: 2026-12-25 JST
- Tested commit: `46a5cd0f1a0a96728e6e388c250bb4ea5e89300e` (`elnath_net`, hot-path lint, save-compat audit)
- Earlier tested commit: `eb09ba486308c2e095a240edf0d18c3bf7a7d645` (`elnath_client`, unchanged since)
- Base: `origin/main` at `dce80629e605d32a21edc3d5e717c1877b753212`
- Host: Windows x86_64, CPU headless tests, debug profile (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Summary of Changes

1. **Split 60 Hz `OwnerState` Egress & Protocol 11 Bump (`P54`):**
   - Bumped `PROTOCOL_ID` cleanly from Protocol 10 (`0x454C_4E41_5448_000A`) to **Protocol 11 (`0x454C_4E41_5448_000B`)** because Lightyear 0.31's `ProtocolCheckPlugin` hashes all registered channels (`UnreliableTick`) and messages (`OwnerTickAck`, `OwnerLedgerDelta`) on connect, preventing Protocol 10 peers from handshaking cleanly. Updated Protocol 11 pins in `token.rs`, `tests/bridge_state.rs`, `tests/net_perf.rs` (`TOKENS`), and the four `audit_save_compat.py` protocol-version references in `README.md` and `docs/SYSTEMS.md` while keeping `MESSAGES`, `STORE`, and `ZONES` BLAKE3 pins unchanged.
   - Tightened `OwnerTickAck` packing (`tick_le: [u8; 2]` wrapping 16-bit tick + `seq: u32` + varint-friendly 34-bit `packed: u64` storing `remaining`, `region_epoch`, `MAX_STAMINA - stamina`, `stamina_delay`, `dodge_remaining`, `dodge_invuln` + `body`) so steady-state walking packs header+combat into 4 bytes (`>= 85%` S→C byte reduction over 60 walking ticks) AND even worst-case max values (`tick = u32::MAX`, `seq = u32::MAX`, `remaining = MAX_HOLD_TICKS`, all combat bits set, airborne `[1_000_000, 50_000, 1_000_000]` at terminal velocity) serialize to `<= 24 B` (`MAX_OWNER_TICK_ACK_BYTES = 24`) in postcard.
   - Added dirty-bit reliable `OwnerLedgerDelta` (`ledger_dirty::*` bitmask) on `Ordered`, sent only when slow-path owner fields (`region`, `inventory`, `expedition`, `skills`, `disciplines`, `boosts`, `commissions`, `material`, `work_ticks`, `met`, `task`, `rejected`, `help`) or terminal stamina/combat transitions (`ledger_dirty::COMBAT`) change. Note: `OwnerState` does not yet carry `OrderBook` market coins (market coin replication is deferred to a later wave per `docs/BACKLOG.md`), so `OwnerLedgerDelta` covers every field present in `OwnerState`.
   - Reconciles authoritative `Skills` (including exact `stride_mm`) via reliable `OwnerLedgerDelta` (`ledger_dirty::SKILLS`) on movement settlement so dropped or reordered direction reversals never lose walking stride.
   - Reliably transmits terminal stamina/combat state transitions (stamina reaching `MAX_STAMINA` idle or `0`, regen delay start/end, dodge start/end, dodge invulnerability start/end) via reliable `OwnerLedgerDelta` (`ledger_dirty::COMBAT`) on `Ordered` so losing unreliable packets never leaves stale idle stamina/dodge state.
   - Sends a reliable `OwnerTickAck` on `Ordered` when nothing reliable has gone to a seated link for `OWNER_KEEPALIVE_TICKS = 16_384` ticks (~4.6 min). Clients order owner ticks by their low 16 bits, so more than 32,767 silent ticks made later acks and the ack inside `OwnerLedgerDelta` look stale. The keepalive is reliable because losing one unreliable keepalive would leave a 32,768-tick gap.
2. **60-Second Graceful Shard Drain State Machine & Durability Hardening (`P100`):**
   - Hardened deterministic pure-integer `DrainController` (`crates/elnath_net/src/drain.rs`) with `DrainPhase::Failed` and `DrainOutcome::{Pending, Drained, Failed}`.
   - Freezes ALL commit-producing actions (`RegionIntent::Expedition`, `RegionIntent::Buy`, `RegionIntent::Barter`) via `DrainController::commits_frozen()` from `FreezeOrderBook` onward (before `FlushCommitWorker` and throughout `DisconnectClean`).
   - Rechecks `pending_commits == 0`, `refused_commits == 0`, and `!commit_worker_stopped` in both `FlushCommitWorker` and `DisconnectClean` before disconnecting clients and before entering `DrainPhase::Drained` / emitting `AppExit::Success`.
   - Tracks confirmed vs failed commits explicitly in `CommitWorker` (`confirmed()`, `failed()`, `has_failures()`) and checks `RepairCommits::stats().refused > 0` / worker faults so permanent store rejections transition to `DrainPhase::Failed` (`DrainOutcome::Failed`, `ZoneServer::fault()`, `AppExit::error()`) instead of reporting clean durability.
   - Wired operational graceful shutdown (`ZoneServer::begin_graceful_drain`, `GracefulShutdownSignal`, `enable_graceful_shutdown`) into `crates/elnath_net/src/bin/elnath_server.rs` (`serving_app`, `install_ctrl_c_drain_handler`, `log_drain_phase`). `serving_app_graceful_shutdown_signal_drives_full_drain_to_exit` requests `GracefulShutdownSignal` directly and checks that `serving_app` drains to exit. It does not raise an OS Ctrl+C event or register the handler.
   - `install_ctrl_c_drain_handler` returns registration failures, and `main` propagates them, so the server exits with an error instead of serving without a drain handler.
3. **Secret & PII Redaction in `introspect.rs` (`P44`):**
   - Fixed `is_ipv6_token` in `crates/elnath_client/src/introspect.rs` to redact valid IPv6 addresses `::`, `::ABCD`, and `FEAB::` (alongside full, compressed, bracketed, link-local `%zone`, and IPv4-mapped IPv6, IPv4, and canonical UUIDs) using `std::net::Ipv6Addr` parsing while keeping unambiguous Rust paths (`std::io`, `foo::bar`, `a::b`, `cafe::beef`, `elnath_client::secondary::render`), versions, timestamps, and game IDs unredacted.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_net -p elnath_client --all-targets -- -D warnings` (earlier commit, not rerun) | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_net -- --test-threads=4` | 207 | 0 | 11 ignored (`profile_history`, `profile_net`, `one_minute_soak_at_each_loss_rate`, and 8 live-PostgreSQL `transactional_persistence` tests) |
| `cargo test --locked -p elnath_client --bin elnath_client introspect -- --test-threads=4` (earlier commit, not rerun) | 9 | 0 | 0 (618 filtered out by `introspect` filter) |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 174 findings, 0 new vs 179 baseline) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; 0 errors; Protocol 11 `0x454C4E415448000B`) | 0 | 0 |

## Long-Idle Regression

`owner_updates_are_accepted_after_more_than_32768_idle_ticks` drives `Seat::refresh_update` into the client's `Owner` across idle spans of 33,000 ticks. After one span the client accepts the first unreliable movement ack. After the next, with unreliable acks dropped, it accepts the reliable settlement. Each span sends exactly 2 keepalives and nothing else. With the keepalive disabled the test fails because the first movement after the idle span is rejected.

## Per-Slice Gates

- **Performance Pass:** Zero per-tick heap allocations on the 60 Hz walking fast path (`OwnerTickAck` is `Copy`, 14–15 B steady-state, and `<= 24 B` worst-case; `DrainController::advance` is pure integer arithmetic with zero allocations and zero wall-clock syscalls; `is_secret` IP/UUID checks use zero regexes and zero allocations). Walking S→C owner egress drops by `>= 85%` over 60 ticks.
- **Good Coding Practices Pass:** Zero new `.unwrap()` / `.expect()` calls in runtime code (`lint_hotpaths.py` remains at 174 findings vs 179 baseline); zero `clippy -D warnings` diagnostics across all `elnath_net` and `elnath_client` targets; `DrainController` freezes all commit-producing actions before flush, rechecks pending commits before disconnect/exit, and fails explicitly (`DrainOutcome::Failed` + `AppExit::error()`) on permanent store refusal or worker fault.

## Callers Checked

- `crates/elnath_net/src/lib.rs` (`PROTOCOL_ID`, `OwnerTickAck`, `OwnerLedgerDelta`, `ledger_dirty::COMBAT`, `protocol`) — exercised by `owner_tick_ack_worst_case_max_values_fit_within_24_bytes` and all 207 passing `elnath_net` tests.
- `crates/elnath_net/src/server.rs` (`ZoneServer::publish`, `seat`, `step`, `advance_drain`, `begin_graceful_drain`, `enable_graceful_shutdown`) — exercised by `owner_tick_ack_size_and_60_tick_walking_egress_reduction_with_client_parity`, `protocol_10_token_and_handshake_are_refused_by_protocol_11_server`, `dropped_and_reordered_direction_reversal_converges_authoritative_stride`, `owner_updates_are_accepted_after_more_than_32768_idle_ticks`, `terminal_stamina_and_combat_transitions_converge_under_unreliable_packet_loss`, `drain_freezes_expedition_repairs_and_rejects_commit_producing_actions`, `permanent_store_refusal_during_drain_fails_instead_of_reporting_drained`, `zone_server_graceful_60s_drain_rejects_logins_freezes_orders_and_flushes_commits`, and all integration tests (`convergence`, `net_perf`, `wan_load_stress`, `udp`, `reconnect_gift`, `restart_gift`, `restart_gift_process`, `market`, `bridge_state`, `private_news`, `seat_revocation`, `zone_prefetch`).
- `crates/elnath_net/src/bin/elnath_server.rs` (`serving_app`, `log_drain_phase`) — exercised by `serving_app_graceful_shutdown_signal_drives_full_drain_to_exit`. `install_ctrl_c_drain_handler` — `ctrl_c_handler_registration_failure_is_returned` registers it once and checks that a second registration returns an error.
- `crates/elnath_net/src/client.rs` (`Owner`, `receive`, `ZoneView::read`) — exercised by `net_perf::replicated_state_and_saved_files_are_pinned`, `convergence`, `wan_load_stress`, and live client/server parity tests.
- `crates/elnath_net/src/persistence/commit_worker.rs` (`CommitWorker::confirmed`, `failed`, `has_failures`, `is_flushed`, `is_stopped`, `poll_flush`) — exercised by `poll_flush_and_is_flushed_track_commit_drain_barrier_without_losing_items`, `has_failures_tracks_permanent_refusals_and_worker_panics`, and `permanent_store_refusal_during_drain_fails_instead_of_reporting_drained`.
- `crates/elnath_client/src/introspect.rs` (`redact`, `is_secret`, `is_ipv6_token`, `EventLog::push`) — exercised by all 9 `introspect::tests::*` tests including `::`, `::ABCD`, `FEAB::`, and Rust path preservation.
- `crates/elnath_client/src/online.rs` and `crates/elnath_net/src/movement.rs` — compiled and clippy-checked cleanly against `OwnerState` / `Owner` / `ZoneView`.

## Limitations

- No test raises an OS Ctrl+C event or runs `main` with a failing registration. The handler closure, the second-press exit and the resulting process exit code are checked by code reading only.
- The long-idle test calls the server and client owner-state code directly, without a network transport.
- Headless CPU tests only; no interactive human playtest or GPU render run was performed (this slice is headless netcode, persistence drain, and log redaction).
- The 8 live-PostgreSQL `transactional_persistence` tests, 2 release timing profiles (`profile_history`, `profile_net`), and the 2-minute `one_minute_soak_at_each_loss_rate` soak test remain `#[ignore]`d as in standard CI.
- `OwnerState` does not yet carry `OrderBook` market coins (deferred per `docs/BACKLOG.md`).
- Only the minimal Protocol 11 version strings verified by `tools/audit_save_compat.py --check-repo` were updated in `README.md` (1 line) and `docs/SYSTEMS.md` (3 lines); full index/map regeneration (`ARCHITECTURE_MAP.md`, `FEATURE_CATALOG.md`, `BACKLOG.md`) remains deferred to wave rollup.
