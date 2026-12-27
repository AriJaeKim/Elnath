# Zone digest timestamps and escrow freeze during drain

- Tested on 2026-12-27 JST
- Code commit `c5c7d16df0f2eceb49f4c977b4665d4e62fb224b`
- Base `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Windows 11 Pro, Ryzen 7 7800X3D, CPU only, debug and test profiles without debug symbols. One build job, one test thread, no compiler wrapper.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_net --all-targets` | 257 across 32 targets | 0 | 12 ignored (8 live PostgreSQL, 3 release timing profiles, 1 long WAN soak) |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0) | 0 | 0 |

The library passed 145 tests, the binaries passed 19 and the integration targets passed 93. The default WAN stress test ran. The all-target test log has SHA-256 `6052c3d981f7b761c2e01e1629dcf7627164ecd9febcd60b79ac632941f93c8e`.

## Callers checked

### P1 #1 — Digest timestamps

`ZoneServer::publish` used the current tick for the last cached digest. The live server samples every 60 ticks. The desktop client uses `ZoneStamp.tick` to pace movement, so that clock still advances every tick. Protocol 13 retains its positional layout. The digest string is empty between samples. Every nonempty digest describes the exact stamped tick. `ZoneServer::latest_digest` returns the cached tick and hash together. `ServerMetrics.digest_tick` reports the same tick.

`live_zone_stamp_digest_recomputes_at_1hz_with_exact_60th_tick_parity` checks every tick through 240, with five computations including tick zero. `off_cadence_digest_tick_survives_resume_until_the_next_sample` forces a pause refresh at tick 1 and checks that diagnostics retain it through tick 59 before advancing to 60. `message_bytes_are_pinned` covers Protocol 13 encoding.

For the same 240 stamps, postcard encoded 28,673 bytes with the prior cached string on every tick and 13,569 bytes with exact samples only. The test reconstructs the old payload from the cache. It saves 15,104 bytes and avoids cloning the string on 236 ticks. These are serialized component sizes before transport overhead.

### P1 #3 — Escrow changes during drain

The previous submission check missed notice reservations, gift payouts and pruning. Even a free post can trigger refunds. `ZoneServer::step` now rejects queued posts, gifts, buys, barters and expedition actions at execution. `Atlas::step_with_refund_policy` carries the freeze into active ticks and dormant catch-up. Midnight keeps the expired card and its escrow together until the next unfrozen prune. The first frozen step is recorded in `Frames` so replay can reproduce the transition inside a run of identical inputs.

- `frozen_funded_post_and_paying_gift_are_rejected_before_consuming_anything` reserves a real bounty and proves a normal gift pays it. The frozen run rejects both queued actions and preserves the inventory, book, card and escrow.
- `frozen_midnight_defers_refund_across_replay_and_checkpoint` compares normal and frozen expiry, checks byte-identical replay across the freeze and from checkpoints, rejects a free post, and verifies exactly one refund after restart.
- `frozen_return_to_a_dormant_region_defers_its_overdue_refund` crosses back into an overdue region with and without the freeze. Only the unfrozen return refunds the poster.

## Limitations

The tests seed a validated funded checkpoint and advance fixture clocks to exercise expiry. Normal gameplay funding is outside this change. A client that misses a sampled stamp must wait for another sample. No desktop, GPU, human playtest or live database run. Index refresh, architecture map verification and independent review are deferred to rollup.

## Blind review follow-up, 2026-12-27 JST

- Reviewed head `45bcf3b7e9e9bf2fa982ed0b7c2597bc629cbf83`
- Code and tests at `b379037b6a9f373f82ededa0a06f3a0a76039cba`
- The next commit, `Record deferred refund and drain replay verification`, updates only this report.

### Findings and coverage

- **P2, deferred refunds.** The simulation credits the poster before removing the expired card and escrow. A failed deposit leaves both in the save for the next unfrozen midnight or post. Posting skips the board's automatic expiry sweep. A full board rejects a post if no slot can be released. `overflowing_deferred_refund_survives_a_post_and_restart_until_credit_fits` uses a direct market credit to model a competing payout after restart. At `u64::MAX`, the original code lost the old card. The fixed run keeps both obligations across a second restart, then refunds only the overdue bounty once the new reservation has made room.
- **P2, board visibility.** `Simulation::region_board` supplies the region day to `civics::view`. `frozen_midnight_defers_refund_across_replay_and_checkpoint` checks visibility before midnight, verifies the hidden card and held coins during freeze and after restart, and observes one refund. The overflow test also checks that a new active notice stays visible.
- **P3, metrics.** `log_metrics` prints `digest_tick` next to the live tick and uses `unknown` for a missing sample. Checked the format in source and compiled the server. No live log capture.
- **P3, dormant replay.** `frozen_return_to_a_dormant_region_defers_its_overdue_refund` now compares replayed and live save bytes after both the frozen and unfrozen returns.

### Checks on the code commit

One build job and one test thread, with compiler wrapping and debug symbols disabled.

| Command | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `cargo test -p elnath_sim --all-targets` | 519 | 0 | 20 |
| `cargo test -p elnath_net --all-targets` | 257 | 0 | 12 |
| `cargo test -p elnath_core --lib notice::tests` | 4 | 0 | 0 |

`cargo fmt --all -- --check` and `cargo clippy -p elnath_sim -p elnath_net --all-targets -- -D warnings` passed. `python -I -B tools/audit_provenance.py` passed for 898 crates and 60 assets. `python -I -B tools/audit_privacy.py` reported 0 findings. `git diff --check` and `git diff --check HEAD^ HEAD` passed.

All-target log SHA-256 hashes

- `elnath_sim` across 35 targets — `da5d4870047361ede0316a1519af849e6b133e315f2cd34c910b018d77ea120e`
- `elnath_net` across 32 targets — `31540c193fda86d85e44dccd46faa60f64bfc1dd262e49c8bf69c85419825bbe`
