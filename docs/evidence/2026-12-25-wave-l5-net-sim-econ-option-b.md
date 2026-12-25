# Bounded replay frames, open-seat cleanup, cached digest, packed trail and capped resident stores

- Date: 2026-12-25 JST
- Tested commit: `c3cd4e25c271c06dd4716d67c88ff5a53c1bfa5c` for the rows under [Review fixes](#review-fixes). Every other result, timing and count is from `3d37138ce89e5ca35dfebf722ef2d869e584c7f1` and was not repeated.
- Base: `origin/main` at `06280c2db6e7c9b10ecb3b2c1f0d0b3d45bb31b9`
- Host: `primary Windows 11 desktop`, Windows 11 Pro 10.0.26300, Ryzen 7 7800X3D, CPU only, Rust 1.100.1. Debug build for the test suites, release build for timings and long tests. `CARGO_BUILD_JOBS=2`, and `CARGO_PROFILE_DEV_DEBUG=0` for debug builds.

## Result

- **Replay frames.** `ZoneServer` keeps at most 8,192 runs of equal frames and then sets `frames_truncated`. `elnath_server` records none. Memory over 20,480 ticks of changing input stays at the limit, and the frames that were kept still replay.
- **Open seats and disconnects.** `leave` and a closed link clear the client's seat, owner state and `ZoneView`, so nothing is submitted or sent again until the next join. A seat taken with an open token is free 60 s after its link ends, or as soon as its peer joins another seat. A seat its peer named stays reserved.
- **Digest.** An occupied region reuses the JSON of its routines, events, stall, memories and order book. The median digest takes about 72% less time in a region of 64 residents with a day of history. The whole tick gains about 27%, not the 80% that was asked for. See [Timings](#timings).
- **Trail.** An entry is 16 bytes. The table is 512 KiB per region.
- **Economy Option B.** A resident store holds 64 supplies and loses an eighth each midnight. A buyer still pays 3 and the maker receives 2. A save with a larger store loads with 64.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked --no-fail-fast -p elnath_net -- --test-threads=2` | 181 | 0 | 11: eight need PostgreSQL, two timing profiles, one loss soak |
| `cargo test --locked --no-fail-fast -p elnath_core -p elnath_sim -p elnath_worldgen -- --test-threads=2` | 388 (31, 297, 60) | 0 | 18: eleven timing profiles, seven long tests |
| `cargo test --release --locked -p elnath_sim --test sim_perf -- --ignored --nocapture --test-threads=1` | 7 | 0 | 0 |
| `cargo test --release --locked -p elnath_sim --test atlas_codec -- --include-ignored --test-threads=1` | 5 | 0 | 0 |
| The same with `--ignored` for `economy_stress`, `seed_sweep`, `deterministic_race_invariants` and `atlas_profile` | 1, 1, 1, 1 | 0 | 0 |
| `cargo test --release --locked -p elnath_sim --lib -- --ignored --nocapture --test-threads=1 a_million hits_beyond` | 2 | 0 | 0 |
| `cargo test --release --locked -p elnath_net --test net_perf -- --ignored --nocapture --test-threads=1` | 1 | 0 | 0 |
| The same with `--ignored` for `elnath_worldgen`, `npc_memory_and_markets` and the `elnath_net` library (timing profiles) | 3, 1, 1 | 0 | 0 |
| `cargo test --release --locked -p elnath_net --test wan_load_stress -- --ignored --nocapture --test-threads=1` | 0 | 1 | 0 |
| `python -B -m unittest test_economy_audit test_economy_report test_economy_sim`, in `tools` | 40 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

The two debug suites ran at the same time and together cover the four crates.

**The failure is on the base too.** `one_minute_soak_at_each_loss_rate` is an opt-in test. It stops at its bandwidth limit with `173932 B/s` on the base commit and with the same number here. It is not fixed.

## Review fixes

Two reviews of `91a47bac` found that a peer moving from one named seat to another freed the first one, so an open token could take it with its saved actor and pack. Joining now frees only the peer's idle open claims. A peer can therefore hold several named seats. `ZoneServer::slot` returns the connected one, then the one it left last.

Run on `c3cd4e25c271c06dd4716d67c88ff5a53c1bfa5c`:

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked --no-fail-fast -p elnath_net -- --test-threads=2` | 182 | 0 | 11 |
| `cargo test --locked --no-fail-fast -p elnath_sim -- --test-threads=2` | 298 | 0 | 15 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

`a_peer_that_moves_between_named_seats_keeps_the_first_from_open_tokens` and `a_region_checkpoint_over_the_store_cap_loads_at_the_cap` are new. Each fails when the line it covers is reverted. The seat test calls `ZoneServer::seat` directly, without a netcode link.

## Timings

`profile_occupied_digest` in `sim_perf.rs`: two actors walk for 2,400 ticks among 64 residents who have a day of history. The save is 63,567 bytes. Three runs, median µs. The full digest encodes everything, as every tick did before for an occupied region.

| Per tick | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| Step | 190.0 | 178.4 | 211.2 |
| Full digest | 125.3 | 100.6 | 116.8 |
| Cached digest | 33.4 | 28.9 | 33.1 |
| Cached digest on the one tick a second when residents decide | not separated | 205.9 | 240.3 |

Run 1 sorted the deciding ticks into the wrong row, so 40 of the 2,360 cached samples were deciding ones. The run came before the commit and only that sorting changed. On a deciding tick the cached digest takes about twice as long as a full one, because it encodes each part into its own buffer. The 27% for the whole tick is step plus digest, with the same step time assumed on both sides.

`net_perf`, base and this commit in turn, two runs each, median µs:

| `ZoneServer` tick | Base | This commit |
|---|---|---|
| Hamlet, 4 seats | 17.5, 17.3 | 21.1, 16.7 |
| Generated, 16 seats | 109.4, 136.4 | 106.5, 111.0 |

These residents have almost no history, so there is little to reuse. The difference is within the noise. The step now takes most of the tick, so a faster digest cannot give 80%.

## Pins

The economy rules changed 21 recorded digests and hashes in `sim_perf.rs` and `atlas_codec.rs`. Before that, the same code ran in release with the cap at 65,535, no spoilage and no tax. Every old pin passed: the four `atlas_codec` seeds, half a minute, a day, 64 seeds for two days, 30 days and the border crossings. The trail and the cache therefore change no byte.

## Economy

`stall_turnover.rs`, generated villages, seeds 7, 42 and 99:

| | Seed 7 | Seed 42 | Seed 99 |
|---|---|---|---|
| Supplies in all stores after 365 days, before | 5,600 | 21,360 | 12,634 |
| The same now | 107 | 433 | 274 |
| Discarded / made in 30 days | 26 / 100 | 30 / 105 | 30 / 105 |

No store is above 64. Sales in 30 days stay at 59.

## Callers checked

- `ZoneServer::frames`: every `replay(atlas, zone.frames())` test passes unchanged. `elnath_server` calls `stop_recording`, and its tests pass.
- `Owner` and `ZoneView`: `seat_cleanup`, `convergence`, `seat_tokens`, `seat_recovery`, both gift tests and `udp`.
- `Atlas::digest`: `the_cached_digest_is_the_full_digest_after_every_kind_of_change` compares it with `digest_uncached` on each of 1,437 ticks, with every player action, memory, gossip and order book writes, a midnight, crossings and a restore.
- `Atlas::restore`: the desktop and the server call it through `load_atlas` and `load_zone` in `elnath_net/src/persistence.rs`. Persistence tests cover solo to server and back. `an_over_cap_save_loads_at_the_cap_in_occupied_and_dormant_regions` loads a save with 200 supplies in every store at 64.
- `Simulation::restore`: `a_region_checkpoint_over_the_store_cap_loads_at_the_cap` does the same for a single-region checkpoint.
- The terminal game (`Journal`, `Game`) uses neither. Its save is a command journal without resident stores, so the cap does not apply to it.
- `Simulation::fast_forward`: a skipped night and a stepped one give the same stores.
- `elnath_client`: read only. No public item it uses was removed or changed its signature.

## Limitations

- `elnath_client` was not built or tested, as the task required. No GPU run, and no person played it.
- The PostgreSQL tests did not run. They need `ELNATH_DATABASE_URL`.
- The next player to claim a freed open seat gets that seat's saved actor and pack.
- After 8,192 runs, `frames()` holds only the start of the session. Check `frames_truncated` before replaying it.
- Loading a new save in an older build was not tested. The save format did not change, but the older build would apply the old economy rules.
- The review fixes have not been reviewed independently.
