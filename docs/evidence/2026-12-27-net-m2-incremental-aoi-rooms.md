# M2-4 incremental AOI membership and room retirement

- Date: 2026-12-27 JST
- Tested commit: `474596ba362a91ede4f910a13eb11d5e55bb7735`
- Base: `origin/main` at `54fbdcf61431ab78553483f806964233d7c11c4b`
- Host: Windows 11, Intel Core i7-11370H, unoptimized Rust test profile. Two Cargo jobs, dev and test debug info disabled, one test thread.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_net --all-targets` | 252 | 0 | 12 ignored |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `git diff --check` and `git diff --check origin/main HEAD` | pass (exit 0 each) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | fail (exit 1), stale map | 0 |

The 32 targets passed 140 library tests, one CLI test, 18 server binary tests and 93 integration tests. The 12 ignored tests comprise three release timing profiles, eight live PostgreSQL tests with `ELNATH_DATABASE_URL` unset and the two-minute WAN stress test. The standard loss, jitter and seat churn test passed with replay parity at tick 433.

## Callers checked

- `ZoneServer::seat` and `publish` use the body's last position and the seat's last view as forward memberships. Each address tracks its body and viewer counts. A one-cell step changes three of nine subscriptions. An unchanged cell skips all room edits.
- `aoi_roaming_matches_full_visibility_in_both_join_orders` compares Replicon's actual room filter bit against region equality and `in_interest` for two clients, two actors and two residents over 192 ticks. It checks the public stamp, both orders of inserting client visibility and rooms, and reverse counts. The convergence integration test exercises two clients crossing under loss and reconnecting.
- `links` and `Seat::vacate` return counts to the pre-join resident snapshot for both a missing link and a surviving disconnected link. Revocation and graceful drain share that cleanup. Reoccupying a queued cell preserves its ID until `publish` removes the inactive region's last resident.
- Across 2,048 alternating adjacent steps and region changes, the fixture kept 16 resident cells and nine viewer cells after each retirement pass. The map peaked at 34 entries with two disjoint views. The highest allocated ID was 34, with ID 0 reserved for `everyone`. The live map plus free pool stayed at or below 34.

## Performance

The baseline used `cargo test -p elnath_net --lib aoi_warmed_ticks_and_crossings -- --nocapture` on the base with a temporary timing harness calling the original view guard, placement, watch and recycle methods. The committed harness ran in the full suite with `RUST_TEST_NOCAPTURE=1`. Both measured one moving actor and one viewer in the same seeded server fixture with 256 warm-up ticks and 10,000 timed ticks per case.

| Movement | Base µs/tick | Tested µs/tick | Tested allocations + reallocations |
|---|---:|---:|---:|
| 1 mm within cell | 1.002 | 0.947 | 0 |
| 8,000 mm between adjacent cells | 39.307 | 33.086 | 0 |

The intra-cell result (1.002 → 0.947 µs) shows no measurable regression. These are elapsed CPU-path timings from single debug runs. The thread-local unit test allocator covers placement, subscription, Replicon observers and recycling. Startup, capacity growth, simulation, transport and full-frame latency are outside the measurement.

## Implementation and limitations

The zone registers Lightyear 0.31.0's `Rooms` directly with Replicon 0.45.11. Bevy's `modify_component` retains bitset storage and triggers visibility updates. The zone has flat entities, so it skips the room plugin's hierarchy cloning. Future `ReplicateLike` children would need hierarchy support. The reverse accounting uses the Socket.IO in-memory adapter pattern as a design reference. No dependencies, wire fields, Protocol 13 rules, simulation authority or save formats changed. The two transaction-store file edits expose the existing allocator only in unit tests.

Index refresh is deferred to the rollup PR. All four shared indexes remain unchanged. Independent blind review on the final head is pending before rollup. GPU and human playtesting are inapplicable to this headless change.
