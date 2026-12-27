# Polymath 6.1 workshop maker rankings

Tested `5283c7b95b36fc071c56f4d5614974844f753325` on 2026-12-28 JST, based on
`origin/main` at `afea0127688a46535333d012590c750f0983562b`. Windows 11,
Intel Core i7-11370H, unoptimized dev and test profiles with debug info disabled.

## Callers and replay

Active stepping and dormant catch-up each borrow the market for one decision
round. Only a finishing maker with one to four slots open can trigger a scan.
Each trade keeps up to four sorted counts on the stack, including ties.
After a maker stocks a piece, incrementing the last equal count preserves
the sorted order. Even if a tie extended beyond the buffer, only the first
`k - 1` ranks can still matter because stocking consumed a slot.

- The test-only reference uses the prior strictly-lower peer count capped at
  four. The six-maker test compares all 729 assignments of three output levels
  with one through five openings, including expired listings.
- On seeds 7, 42 and 99 the 30-day buyer runs compare daily digests and ledgers
  with the peer scan and with periodic restarts. They exercise active visits
  and dormant intervals.
- Without buyers, all 1,095 daily market snapshots match in listing order.
  A listing lasts at least 14 days, so the snapshots cover every new piece.
  At days 30, 90 and 365 on each seed, the tests also compare maker supplies
  and lifetime output, BLAKE3 state digests, sealed region checkpoint bytes
  and the encoded Schema 1 atlas region delta against the reference's
  uncached delta. The ranking never enters serialized state.

## Performance

The tied-output fixture starts with four open pot slots and 16 equal makers.
Only every fourth maker arrives, so all 16 decisions occur while the stall
still has room. Both paths stock the same four listing IDs in the same order.

| Per round | Original scan | Ranked |
|---|---:|---:|
| Same-trade outputs read | 256 | 16 |
| Heap requests / bytes | 0 / 0 | 0 / 0 |
| Median elapsed time (µs) | 17.671 | 13.633 |

Peer visits fell **93.75%**, above the 50% requirement. The thread-local
allocator counts allocations, zeroed allocations and reallocations. It wraps
a complete round including first use, updates and stocking. Village creation
and reserving the existing stall vector's capacity happen before measurement.

The timing path disables visit counting. Five pairs of 2,000 rounds alternate
which version runs first. Sorted elapsed nanoseconds per round from
`Instant` were 8,482 / 10,382 / 17,671 / 18,002 / 18,114 for the scan and
7,152 / 10,646 / 13,633 / 13,661 / 13,669 for the ranking. The median fell
22.85% on this CPU-only fixture. Timings include scheduling noise on a shared
host and do not predict whole-simulation throughput.

## Commands

PowerShell settings for the verification run were

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:RUSTC_WRAPPER=''
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:RUST_TEST_THREADS='1'
```

The test run also used `$env:RUST_TEST_NOCAPTURE='1'` to capture fixture output.
Preflight readings before formatting, Clippy and tests respectively were
41.0%, 42.6% and 41.6% RAM, 34%, 9% and 13% CPU, and at least 152.4 GiB free.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim --all-targets` | 529 | 0 | 20 ignored |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | 0 | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | 0 |

The test command exited 0 across 35 test binaries, including empty targets.
The library contributed 259 passes and 3 ignored tests. Other targets
contributed 270 passes and 17 ignored tests. No tests were filtered out.
The 20 opt-in cases were three large library sweeps, two Atlas profiles,
one longer race, the separate economy year sweep, one NPC and order-book
profile, two seed sweeps, the full session limit, eight simulation profiles
or soaks and one ore-generation comparison. Atlas prefetch panic messages
were injected by the passing fault-handling test.

## Limitations

The four index updates and independent blind review are deferred to rollup.
The architecture check was read-only. This slice adds no dependencies and
changes no rendering or input paths. No GPU run or human playtest was performed.
