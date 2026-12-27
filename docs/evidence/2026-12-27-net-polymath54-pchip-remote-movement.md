# Polymath 5.4 remote movement with shape-preserving cubic interpolation

- Date: 2026-12-27 JST
- Tested commit: `2518ec34843dea6c129ed6da83d05594795b3ea2`
- Base: `origin/main` at `a3c699892059f8d1a618b045c48b0a0029797896`
- Host: Windows 11, Intel Core i7-11370H, debug tests, one Cargo job and one test thread. Dev and test debug info disabled. Test output capture disabled for the measurements.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_net --all-targets` | 261 | 0 | 12 ignored |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 errors | 0 |
| `git diff --check` and `git diff --check origin/main HEAD` | pass (both exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | refresh deferred to rollup |

The 32 test binaries include 149 library passes, 19 binary unit-test passes and 93 integration passes. Eight new movement tests passed. The unchanged Protocol 13 `net_perf` suite passed all four byte pins covering messages, tokens and revocations, store commits, and replicated state and saved files. Three release profiles, eight PostgreSQL cases and the two-minute simulated WAN soak were ignored. The PostgreSQL wrapper passed without running SQL because the database URL was unset.

The first Clippy invocation stopped on invalid metadata from an interrupted dependency build. After isolating that partial artifact, the same command rebuilt it and passed on the tested commit.

## Callers checked

The network tests drive `RemotePoses::frame` and `sample`, the interfaces used by the connected desktop's `online::present` and `online::sync_avatars`. The client calls were inspected in source. The movement tests and loopback UDP test exercise remote tracking. The change stays in presentation, with no new dependency or change to protocol, simulation, prediction or journal.

## Motion and allocation results

The seeded test uses repeated acceleration and braking along one axis, four render frames per tick and zero to three frames of arrival jitter. Each profile compares 16,382 consecutive velocity changes from rounded positions, including stalls and fallbacks. Velocity is the frame displacement times four, in mm/tick. The statistic is the nearest-rank p95 of the absolute change in velocity.

| Loss setting | Dropped packets | Linear p95 | PCHIP p95 | Reduction |
|---|---|---|---|---|
| 5% | 220 / 4,096 | 16 mm/tick | 8 mm/tick | 50% |
| 10% | 397 / 4,096 | 16 mm/tick | 8 mm/tick | 50% |

- The independent linear oracle matched the cursor and refill counter bit for bit, and the latest tick exactly, on both traces and a separate stall, stale-packet and refill sequence.
- Three straight strokes with unequal tick intervals gave 3,075 samples with zero component overshoot and 0.597614 mm maximum lateral deviation. The curve bounds reserve room for millimetre rounding and can conservatively select linear interpolation.
- Checks cover all three stencil edges at 12/13 ticks and 1,000/1,001 mm, reversals, large bends, extreme coordinates, ring wrap, a late neighbor, AOI exit and same-ID re-entry.
- `tx_store::count_allocations` recorded zero allocations or reallocations during 4,096 frames and 1,142,784 lookups for 255 other actors, 16 residents and 8 wildlife. The counter includes first insertion and excludes construction of the reserved vector and input map.

## Performance

An isolated local `rustc --edition 2024 -O` timing harness used the base and tested remote interpolation code with equivalent identity and position types. It measured one frame plus 279 lookups, alternating the order of the implementations over four runs of 4,096 frames each after 128 warmup frames per run. Positions advanced 40 mm per tick with two frames per tick. Median time rose from 24.8 to 29.4 microseconds and p95 rose from 36.3 to 38.4 microseconds. These are host-dependent CPU timings under concurrent load, separate from the deterministic motion assertions.

## Limitations

No desktop build, GPU run, human playtest or live WAN measurement. The jitter fixture establishes the reduction on the specified traces only. Architecture map regeneration, feature catalog, systems and backlog updates are reserved for the combined rollup. Independent review of the final slice head remains a rollup prerequisite.
