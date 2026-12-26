# Live Argus paging · 2026-12-26 JST

Slice 148-D tested code commit `9203337ad1ccbd05a0c2dc5e793d8ac5d5b65a41` on base
`8a398853f44309799afb9c59da61819e1006fef1`.

## Reading a snapshot

Start `elnath_client --inspect-live 0` and connect to the printed IPv4 loopback
port. A fixed port is also accepted. The listener is off by default. Any local
process can connect while it is enabled. Only one reader is served at a time.

Send `NEXT` followed by LF for each JSON line. The first complete command freezes
the scene, simulation summary, presentation and log ring in Bevy's Last schedule.
Each response carries the same connection-scoped `snapshot_id`, a zero-based
`page_index` and a `next_page`. Stop when `next_page` is null, then reconnect for
a fresh snapshot. Node and event cursors advance independently. The existing
`--inspect-page` and `--inspect-events` options select the starting windows.

Malformed commands, unavailable state, oversize responses and 30 seconds of
inactivity close the reader. The 256 KiB limit includes metadata and LF.
Redaction is pattern-based. Inspect logs before sharing them.

## CPU checks

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- introspect:: help::` | 21 passed (13 inspector, 8 help), 0 failed, 0 ignored, 870 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | Passed, 0 warnings and 0 errors |
| `cargo fmt --all -- --check` | Passed, 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings across 525 tracked files at the code commit |
| `git diff --check` | 0 whitespace errors |

The loopback test advanced play, changed the scene and evicted the original
events between page requests. It verified ordered, complete retrieval, stable
hashes, a fresh snapshot on reconnect and journal replay. Other cases checked
default-off registration, invalid arguments, fragmented input, rejection of
`STEP`, filtered events after node exhaustion, path and hostname masking, and
acceptance at 262144 bytes with rejection at 262145 bytes. An initial filtered
event assertion miscounted fixture sequence numbers. The corrected expectation
is 9, 6, 3, 0 after skipping 12.

The optional hot-path scan found no issues in the inspector or help code.
Seven existing unwrap/expect findings in main.rs were outside this change.

CPU only. No renderer, human playtest, online session or custom VRM cloth
validation was run. The architecture map, feature catalog, systems list and
backlog refresh are deferred to the rollup.
