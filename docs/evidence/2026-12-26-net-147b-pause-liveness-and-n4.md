# Pause liveness and refused links

Tested code `b4aafcc5fa494ea15afa4fce9e751e93600838a9` on base `3fc4fe9caf860a3084e08d0863effd6324f9ab01`. CPU only, with in-process Lightyear and loopback UDP. No GPU run or human playtest. Protocol 12 and the wire layout are unchanged.

## Behavior

- The desktop keeps the ten-second deadline for initial seating. Once seated, it follows Lightyear's transport state. The connected test pumps 660 manual network frames (about 11 seconds) with the atlas paused. It delays the owner's region during a resumed jump, checks that the previous snapshot stays visible, then checks that the stamp, pose and owner converge. Stopping server updates while leaving the channel open produces an error exit within four seconds of network time.
- The server marks only the refused link as disconnecting. Lightyear despawns it by the end of that frame. The seat-token test counts actual link entities across 17 refusals, including eight successive challenges to an occupied seat. The local client observes closure on its next update.
- The UDP test initially found a second link after late traffic from the refused peer. Cleanup now discards ignored datagrams' unclaimed UDP links, preserving active handshakes and seats. The test checks one surviving link both at refusal and after the peer disconnects. Lightyear 0.31 does not expose a targeted netcode disconnect packet through its server component. UDP peers still detect silence through their token timeout (three seconds for zone-issued tokens). Refusal reasons stay in the server log.

## Checks

The verification commands used an empty `RUSTC_WRAPPER`, two Cargo jobs and zero dev and test debug info.

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_net --lib --test seat_cleanup --test seat_tokens --test udp` | 119 passed, 0 failed, 1 ignored. Library 116 passed and 1 ignored release timing profile. Each integration target passed 1 test. |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- online:: connected_` | 10 passed, 0 failed, 0 ignored, 946 filtered out |
| `cargo clippy --locked -j 2 -p elnath_net -p elnath_client --bins --tests -- -D warnings` | 0 warnings, 0 errors |
| `cargo fmt --all -- --check` | 0 differences |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` | 0 whitespace errors |

Host load interrupted several builds. One run hit the existing repair worker test's polling deadline. The full net command passed with `RUST_TEST_THREADS=2` without changing persistence code or deadlines.

`python -I -B tools/generate_architecture_map.py --check` reported a stale map (exit 1). The rollup owns regeneration and verification of the architecture map and updates to the feature catalog, systems list and backlog. The four indexes are unchanged here.
