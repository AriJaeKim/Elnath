# Wave P3-E live exposure and ground trails

2026-12-26 JST · CPU-only client checks

- Base `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`
- Tested code commit `4b3188fb9755774b69e70e77b54e2b852adc48c8`
- No GPU capture or human playtest. The material tests measure linear channels, not final bloom or perceived brightness.

## Live paths

- `main` registers `exposure::adapt` on Update after camera follow, sky sampling and scene lighting. The chase camera reads the current sky and the plaza shelter sample at player eye height. Exposure stays in 9.1–10.3 EV100 and snaps on a new valley or reduced motion. The Purkinje shift derives ambient light from untinted haze each frame, leaving local light colors intact.
- `atmosphere::illuminate` compresses lantern paper above 2.2 to a 3.2 ceiling while retaining color ratios. Lamp intensity and cone inputs are unchanged.
- `main` registers `trails::prepare` at startup and `record` then `draw` on Update. The trail reader consumes player step and dodge cues independently of audio. PostUpdate steps appear on the next Update. Wet paving uses wet cobble, wet terrain uses mud and dry ground uses the dry cobble response. Snow and plaster have no live surface tags.
- One shared plane mesh, two generated masks and 32 opacity levels per mask serve 128 persistent quads. Weather ages marks continuously. Region changes discard pending cues for this reader, erase marks and wet carryover, reset foot alternation and hide the same quads. Hidden captures skip adaptive exposure and trails.
- The systems write presentation state only. The tests check an unchanged simulation digest, the camera bounds, shelter, reduced motion, capture behavior, night paper emission, ring wrap, fading, reuse and zero thread-local heap allocations during warmed exposure and full-pool record/draw calls. These counts exclude renderer internals.

## Checks on the code commit

PowerShell 7 passed an empty `RUSTC_WRAPPER` to Cargo. An earlier test link briefly reached 98% host RAM. The final test run used `_LINK_=/DEBUG:NONE /INCREMENTAL:NO` to reduce linker memory use. The peak observed during monitoring was 74%.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | Passed |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- exposure:: trails:: atmosphere::` | 43 passed (11 exposure, 9 trails, 23 atmosphere), 0 failed, 0 ignored, 0 measured, 841 filtered out |
| `python -I -B tools/lint_hotpaths.py crates/elnath_client/src/exposure.rs crates/elnath_client/src/trails.rs` | 2 runtime files, 0 findings |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check` and `git diff --check be88d90c..HEAD` | Passed |

The additional `python -I -B tools/generate_architecture_map.py --check` reported a stale map. The assigned file list excludes the generated map, feature catalog, systems list and backlog. Refresh those indexes during integration.
