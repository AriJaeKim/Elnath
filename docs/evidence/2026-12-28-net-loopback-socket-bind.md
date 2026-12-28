# Loopback sockets for loopback targets, without firewall prompts

- Date: 2026-12-28 JST
- Tested commit: edfefd92611d13a09d8826f74c09c558537ad13b
- Base: `origin/main` at 430d84fc8af5b40c72c2a334894219d79aa0c5ee
- Host: Windows 11, CPU only, debug, Rust 1.100.1, one build job and one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 1 -p elnath_net` | 278 | 0 | 12 ignored |
| `cargo clippy --locked -j 1 -p elnath_net --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |

An earlier full run of the same Rust sources, before the commit, had 275 passed and 3 failed:

- `issued_tokens_recover_their_exact_seats_after_a_saved_restart_over_udp`: the restored digest differed from the saved one (`seat_recovery.rs:76`), before the restarted server opened a socket.
- `a_killed_server_binary_restores_two_clients_and_their_one_recorded_repair`: timed out waiting for both seats.
- `a_start_refused_for_its_save_or_keys_never_connects_to_postgres`: a file was in use by another process (Windows error 32).

The first then passed 6 of 6 reruns and the other two 3 of 3, before the full run above. The cause is unknown, and the base commit was not run for comparison.

## Callers checked

- `join_udp` (`elnath_client` `online::join` and the UDP tests): the `elnath_net` UDP tests connect over 127.0.0.1. `a_loopback_target_binds_a_loopback_socket` checks the link's local address and, without binding them, the IPv6 and non-loopback choices.
- `join_local`: passes its channel transport through the changed `connect`. Covered by the in-process tests.
- `serve_login`: the refusal moved into `require_loopback`. `a_listen_address_other_machines_can_reach_is_refused` replaces the integration test that listened on 0.0.0.0. It checks the function, not a refused real listener.

## Performance and coding practices

One address choice per connection attempt. No per-tick work, dependency, wire or save change.

## Limitations

- After the first run, Windows had no firewall rule naming this worktree. Nobody watched the screen for a prompt.
- `elnath_client` was not built or tested. Public signatures are unchanged.
- No connection to a non-loopback or IPv6 server was made. No GPU run or human playtest.
