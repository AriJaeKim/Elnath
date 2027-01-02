# Bounded decoding of server messages and a capped plot site cache

- Date: 2027-01-02 JST
- Tested commit: eddc5e73b65b9c687a8c8cdac60417503a7266c2
- Base: `origin/main` at c021465fb59e6967a74e4a847d45b3c334f880da
- Host: Windows 11, CPU only, debug

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `--locked`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_net --lib -- --test-threads=2` | 193 | 0 | 3 ignored: two release timing profiles and `first_site_read_cost` |
| `cargo test --locked -p elnath_net --test net_perf --test seat_recovery --test persistence -- --test-threads=1` | 8 (4 + 1 + 3) | 0 | 1 ignored: `profile_net`, a release timing profile |
| `cargo test --locked -p elnath_net --test mastery_wire --test convergence --test private_news -- --test-threads=1` | 9 (7 + 1 + 1) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass, exit 0, Protocol 15 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0, 0 findings | 0 | 0 |
| `git diff --check c021465fb59e6967a74e4a847d45b3c334f880da..HEAD` | pass, exit 0 | 0 | 0 |

`net_perf.rs` was not changed, and its byte pins pass.

## Callers checked

- `ZoneStamp::digest`, `Rejection::reason`, and the `OwnerState` and `OwnerLedgerDelta` lists: the `elnath_net` unit tests decode values at the limit and one past it. `mastery_wire`, `convergence` and `private_news` cover the replicated messages.
- `read_help`, used by `OwnerState::help`: `only_a_missing_help_trailer_reads_as_none` and `owner_prefix_without_the_help_trailer_works_in_both_directions`. The second used to accept a truncated trailer as no reply and now expects an error.
- `PlotSites::of`, called by `Seat::update_owner`: `the_site_cache_drops_the_region_read_longest_ago` and the existing join, crossing and reconnect tests.

## Limitations

- The lists inside `RegionBoard` are not bounded, and Lightyear's channels have no total message size cap.
- A message cut exactly before the help tag still reads as no reply, which older messages need.
- A region dropped from the cache bakes its plot sites again on the next join or crossing. That cost was not measured.
- `elnath_client` tests and the other `elnath_net` integration tests were not run.
- No GPU run and no human playtest.
