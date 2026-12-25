# Wave N2-D: `elnath_net` DoS/GCRA hardening, 1 Hz `ZoneStamp` digest cadence, and `market.rs` fee ceiling

- Date: 2026-12-25 JST
- Tested commit: `fa531052c815f6121582b5709cd130749c27eade` (P2 follow-up on `4b83913879254fc28f53e3ecfa49ae89588c1898`)
- Base: `origin/main` at `902542705ba0540b27d1cd827f300621dd350f3d`
- Host: Windows 11 x86_64, CPU-only headless test run, Rust `1.100.1`, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`). No GPU run or human playtest.

## Commands

### P2 Shutdown Follow-up (`fa531052c815f6121582b5709cd130749c27eade`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_net --lib -- --test-threads=4` | 88 | 0 | 1 (`persistence::tx_store::tests::encoding::profile_history`, opt-in release timing profile) |
| `cargo test --locked -p elnath_net --test login_service -- --test-threads=4` | 4 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib market -- --test-threads=4` | 5 | 0 | 0 (138 filtered out by `market` filter) |
| `python -I -B tools/lint_hotpaths.py` | pass, exit 0 (0 new findings; 0 in `login_service.rs`, 8 pre-existing in `server.rs`, 11 pre-existing in `market.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 (0 findings across tracked files) | 0 | 0 |

### Initial Wave N2-D Run (`4b83913879254fc28f53e3ecfa49ae89588c1898`)

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_sim -p elnath_net -- --test-threads=4` | 501 (58 test suites) | 0 | 26: opt-in release profiles, 2-minute/365-day/64-seed sweeps, and live PostgreSQL tests requiring `ELNATH_DATABASE_URL` |
| `python -I -B tools/lint_hotpaths.py` | pass, exit 0 (0 new findings; 0 in `login_service.rs`, 8 pre-existing in `server.rs`, 11 pre-existing in `market.rs`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 (0 findings across tracked files) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

New/updated unit tests exercised inside `cargo test --locked -p elnath_sim -p elnath_net -- --test-threads=4`:
- `elnath_net::login_service::tests::rate_limit_is_per_client_and_its_memory_is_bounded` — verified bounded capacity (`MAX_TRACKED_CLIENTS = 4096`), no global lockout on flood, and clock rollback resistance.
- `elnath_net::login_service::tests::spoofed_ip_flood_past_capacity_never_causes_global_lockout` — verified 5,500 distinct spoofed IPv4 addresses do not lock out a fresh legitimate IP while keeping active abusers rate-limited and table size strictly `<= 4096`.
- `elnath_net::login_service::tests::gcra_enforces_per_ip_burst_and_steady_rate_caps_accurately` — verified exact GCRA burst cap (5), steady-state emission pacing (`12 s` per token, zero 2x boundary burst), full-window recovery, and `u64::MAX` overflow safety.
- `elnath_net::login_service::tests::stalled_tcp_peer_does_not_starve_concurrent_login_requests` — verified 4 stalled TCP peers holding partial HTTP headers do not block a concurrent legitimate login request (completed well under `IO_LIMIT / 2`), and verified clean shutdown via `serve_login_until(&listener, &mut svc, &shutdown)` with loopback wake-up connect, pending queue close/clear, worker notification, and listener + all 16 worker threads joined cleanly (`Ok(())`) with zero leaked threads or sockets.
- `elnath_net::server::tests::live_zone_stamp_digest_recomputes_at_1hz_with_exact_60th_tick_parity` — verified 1 Hz cadence (`ZoneServer::DIGEST_CADENCE_TICKS = 60`), exact parity with `Atlas::digest()` at ticks `0, 60, 120, 180, 240`, 5 total digest computations across 240 ticks (vs 241 at 60 Hz), and immediate refresh on `pause(true)`.
- `elnath_sim::market::tests::fee_for_price_uses_ceiling_division_prevents_small_trade_evasion_and_handles_u64_max` — verified `fee_for_price(price, 250) == 1` for all `price = 1..=40`, `0` when `price == 0` or `fee_bps == 0`, `fee <= price` cap and `u128` overflow safety at `u64::MAX`, and end-to-end `OrderBook` double-entry coin conservation.

## Performance Pass (`docs/TOOL_RULESET.md` §3)

- **`server.rs` 1 Hz `ZoneStamp::digest`:** Live servers (`ZoneServer::stop_recording()`, called unconditionally by `elnath_server`) now cache `ZoneStamp::digest` and recompute full-atlas BLAKE3 serialization once every `60` ticks (plus tick `0` and state-boundary events: region crossings, expedition checkpoints, and `pause(true)`), reducing steady-state digest work by ~60x (5 computations over 240 ticks instead of 241) with zero change to the `ZoneStamp` wire format or pinned replay/determinism suites (`net_perf::replicated_state_and_saved_files_are_pinned`, `wan_load_stress`, `convergence`, `udp`, `zone_prefetch`).
- **`login_service.rs` concurrency, shutdown & GCRA:** Fixed bounded pool (`LOGIN_WORKERS = 16`, `MAX_PENDING_CONNS = 64`) keeps all socket I/O outside the `LoginService` mutex with strict `IO_LIMIT` read/write deadlines; `serve_login_until` checks an `AtomicBool` shutdown flag around `accept()` (handling both blocking wake-up connects and non-blocking `WouldBlock` polling), closes and clears `PendingQueue`, notifies all workers, and joins all 16 workers inside `std::thread::scope`; `RateLimit` uses O(log N) `BTreeMap<(u128, u64), K>` expiry/LRU indexing with bounded expired-entry reclamation (`EXPIRED_RECLAIM_BATCH = 8`) and strict `<= 4096` memory cap.
- **`market.rs` `fee_for_price`:** Constant-time `const fn` using pure `u128::div_ceil` with zero heap allocations and zero floating-point operations; `elnath_sim::tests::npc_memory_and_markets::hot_paths_allocate_zero_heap_once_warm` remains 0 allocations.
- **Hotpath lint:** `tools/lint_hotpaths.py` reported 0 new findings across all three edited files (zero new `.unwrap()` / `.expect()`, zero floats or wall-clock calls in `elnath_sim`).

## Good Coding Practices Pass (`docs/TOOL_RULESET.md` §3)

- **Strict disjoint file ownership:** Code changes touch only `crates/elnath_net/src/login_service.rs`, `crates/elnath_net/src/server.rs`, and `crates/elnath_sim/src/market.rs`; `Cargo.lock` and all other crates/docs are untouched.
- **Zero new dependencies:** Implemented using Rust `std` primitives (`std::thread::scope`, `Mutex`, `Condvar`, `BTreeMap`, `u128::div_ceil`) only.
- **Fail-closed & overflow-safe boundaries:** `RateLimit` clamps backwards wall-clock jumps (`now_secs.max(self.last_now)`), computes GCRA arrival times in `u128`, preserves higher-TAT abusers against spoofed-key eviction, and avoids `.unwrap()`/`.expect()` across all new runtime code; `fee_for_price` returns `0` for zero price or zero bps and caps fees at `price_coins`.

## Callers checked

- `crates/elnath_net/src/bin/elnath_server.rs`: calls `serve_login(&listener, &mut service)` (signature unchanged) and `zone.stop_recording()` (automatically enables 1 Hz `ZoneStamp::digest` cadence on live servers); exercised by `crates/elnath_net/tests/login_service.rs::the_binary_serves_tokens_and_prints_no_credential` and `crates/elnath_net/tests/restart_gift_process.rs`.
- `crates/elnath_net/tests/login_service.rs`: full loopback HTTP + UDP connect/revoke/rate-limit integration tests passed.
- `crates/elnath_net/tests/{convergence,udp,market,net_perf,wan_load_stress,zone_prefetch,checkpoint_failure,bridge_state,persistence}.rs`: all `ZoneStamp`, wire-pin (`ZONES`/`MESSAGES`), replay, and convergence tests passed unchanged.
- `crates/elnath_sim/src/market.rs` (`OrderBook::place_buy_order_into`, `OrderBook::place_sell_order_into`) and `crates/elnath_sim/tests/{market,npc_memory_and_markets,economy_stress}.rs`: all double-entry conservation, invariant, zero-alloc, and snapshot tests passed.

## Limitations

- Opt-in `--ignored` release timing benchmarks (`profile_net`, `profile_npc_memory_and_order_book`, `one_minute_soak_at_each_loss_rate`, 365-day/64-seed sweeps) and live PostgreSQL tests (`ELNATH_DATABASE_URL` unset) were not run.
- No GPU capture or human playtest was performed (headless CPU networking and simulation slice).
- `docs/{ARCHITECTURE_MAP,FEATURE_CATALOG,SYSTEMS,BACKLOG}.md` were intentionally left untouched for the Integrator/Rollup step per slice ownership rules.
