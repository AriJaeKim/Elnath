# M2 netcode hardening and Yura's boot sole normals

- Date: 2026-12-25 JST
- Tested commit: 1adb1a6abca70b41b0868c0a3c8ca641f1e6bd87
- Base: main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, Intel Core i7-11370H; debug build with `CARGO_BUILD_JOBS=2`, release build for `net_perf`

The task brief set this file's name, so it has no date prefix.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_worldgen -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_net --no-fail-fast` | 178 | 0 | 11 ignored: 8 need PostgreSQL, 3 are release profiles or soaks |
| `cargo check --locked -p elnath_client --all-targets` | pass | 0 | client tests not run |
| `python -I -B tools/validate_props.py assets/avatars/yura.vrm assets/avatars/traveler-layered.vrm` | pass, exit 0; no zero-length normals | 0 | Khronos glTF-Validator, not installed |
| `python -I -B -m unittest <file>` for each `tools/test_*.py` | 183 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 42 assets, 884 crates | 0 errors | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

- The client check was made at `c6530aa`. The tested commit differs from it by one line of `docs/SYSTEMS.md`.
- `live_postgres_when_configured` counts as passed but does nothing without a database.
- The tool tests ran one file per process. `python -I -B -m unittest discover -s tools -p "test_*.py"` was not repeated on the final commit. On this host it cannot fully pass: `test_textures.py` needs Pillow, which the host Python lacks. Its 4 tests passed in a virtual environment with Pillow; the other 179 passed on the host Python.

## Performance

`net_perf` `profile_net`, release, three alternating runs of each build. Values are the median of the three p50 results in microseconds. Other builds were using the host, so small time differences mean nothing. Allocations per operation were identical in every row of the profile.

| Operation | Base p50 | New p50 | Allocs/op, both |
|---|---|---|---|
| 4 seats: whole server update | 154.0 | 147.4 | 38.32 |
| 4 seats: `ZoneServer` tick | 46.5 | 45.2 | 11.70 |
| 4 seats: publish unchanged state | 2.7 | 2.6 | 0 |
| 4 seats: `Update` schedule (links) | 2.0 | 1.9 | 0 |
| 16 seats: whole server update | 741.2 | 737.6 | 159.78 |
| 16 seats: `ZoneServer` tick | 266.1 | 262.4 | 24.69 |
| 16 seats: publish unchanged state | 5.8 | 5.6 | 0 |
| 16 seats: `Update` schedule (links) | 2.9 | 2.9 | 0 |

The profile does not time an eviction or a login request.

## Callers checked

- Revocation closing a live connection: `tests/seat_revocation.rs` and `tests/revocation_restart.rs`, through the server's revoke calls and the revocation file.
- Login service: `tests/login_service.rs` issues a token over loopback HTTP, connects to a zone, revokes the token and sees the connection closed. `tests/cli_help.rs` covers the `elnath_server` options.
- Yura: 46 normals in mesh 64 (`VH_Boots.VH.Sole.leather`) now hold the area-weighted normal of their adjacent faces. 92 bytes changed and the file size did not. SHA-256 is `a3f5a288957c01423c4ffaa6597797bfb6c049779184c4f2d98308909b314520`.

## Limitations

- An evicted client gets no disconnect packet. It notices through the 3 second netcode timeout, and its client id stays reserved until then. One unconnected link per eviction may remain.
- The server can take about a second to read a revocation written to the file.
- The login service has no TLS and no accounts. It accepts loopback addresses only, so TLS must end at a proxy on the same host. Whoever holds the caller key can request any client id.
- It serves one connection at a time and keeps its rate limit in memory, so a restart clears the limit.
- Seat keys are symmetric, so a compromised zone could mint tokens. Keys are not wiped from memory.
- Yura's Blender source still has the zero-length normals, so a new export would bring them back.
- No GPU run, hidden or visible, and no human playtest. PostgreSQL tests were not run.
