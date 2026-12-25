# Crate race, restarts inside holds and shrinking seeded sequences

- Date: 2026-12-25 JST
- Tested commit: 90524ba8f8bbbf605f4d6df08df9d6ef3fc5ed6d
- Base: `origin/main` at 436fc0ecb4ec44ce3a887d5b32eca71f45c82a02
- Host: `primary Windows 11 desktop`, Windows 11, Ryzen 7 7800X3D, 31.1 GB RAM. Debug build unless the command says `--release`. No GPU.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy --locked -j 4 -p elnath_sim --all-targets -- -D warnings` | pass, exit 0 | | |
| `cargo test --locked -j 4 -p elnath_sim --test deterministic_race_invariants` | 9 | 0 | 1: the full crate race, run below |
| `cargo test --release --locked -j 4 -p elnath_sim --test deterministic_race_invariants` | 9 | 0 | 1: the full crate race, run below |
| `cargo test --release --locked -j 4 -p elnath_sim --test deterministic_race_invariants -- --ignored` | 1 | 0 | 0 |
| `cargo test --locked -j 4 -p elnath_sim` | 270 | 0 | 5: the full crate race, two timing profiles, two long sweeps |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Searches

| Search | States | Transitions | Distinct saves |
|---|---|---|---|
| Two claims on one crate, in one tick or either order | 299 | 676 | 6 |
| Walk home, delivery and a rival's claim | 3,002 | 8,722 | 16 |
| Two gathers, five ticks, restart at any tick | 4,345 | 8,352 | 169 |
| A craft beside a gather, four ticks, restart at any tick | 4,111 | 7,944 | 139 |
| Border crossings, four ticks, restart at any tick | 1,192 | 2,112 | 136 |
| Total by default | 12,949 | 27,806 | |
| Full crate race, ignored by default | 86,749 | 350,828 | 98 |

For the crate searches, the last column counts distinct pairs of a save and its recorded replies.

The eight seeded sequences of 40 steps reached 45 accepted orders, 19 refusals, 33 retries, 6 deliveries, 62 gathers, 10 crafts, 12 gifts, 5 filled orders, 9 favours, 51 crossings and 24 holds cut by a restart.

## Negative controls

Each fault lives in the test harness. Each search ran twice with the same result.

| Fault | Reported trace |
|---|---|
| A repeated delivery receipt pays again | `[Deliver(A.deliver), Crash, Retry(A.deliver), Deliver(A.deliver)]: not one credit per delivery` |
| A restart drops the held input | `[A.gather+B.gather, Restore, A.gather+B.gather]: a restored world took another path` |
| A retry of an accepted order pays | `[A.Ask+B.Idle x1, A.Retry+B.Idle x1]: a retry earned credit`, or the same for B |

The first two are shortest: a search cut one action earlier finds nothing. The third ran once per seed. Five of eight seeds failed, and each shrank from 40 steps to two.

## Performance

- Debug: 9.58 s for the target alone and 9.00 s inside the full suite, against a 15 s limit. Release: 0.73 s, against 3 s. The full crate race took 3.03 s in release.
- Peak working set: 31 MiB debug, 26 MiB release, sampled every 50 ms from the same test binaries.
- Three more debug runs before the commit all passed, in 9.31 to 9.79 s. Only the ignore message changed in the test file after them.
- Runtime code is unchanged, so frame time, tick time and bandwidth are N/A.

## Good coding practices

- The test reuses the `elnath_net` explorer and the village fixture by path. It adds no crate, no `unsafe` and no change to `src`, the manifests or `Cargo.lock`.
- Independent blind review: not done. It is due before the rollup.

## Callers checked

None changed. The tests call production `Atlas::step_with_replies`, `Atlas::save`, `Atlas::restore`, `Atlas::check`, `Atlas::digest`, `Atlas::digest_uncached` and `Game::submit`.

## Limitations

- No simulation race bug was found within these bounds. The crate searches allow one crash and one repeat.
- The schedule searches cover four or five ticks from prepared starts, not whole tasks.
- The ground never runs out, so two gathers do not compete for one item. The crate covers exclusive pickup.
- A crash is a restore of the last committed save. Torn writes, sockets, seats, the zone server and PostgreSQL are not exercised.
- The seeded sequences use the village fixture, not generated terrain.
- No person played this and no client ran.
