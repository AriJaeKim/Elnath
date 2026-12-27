# Contiguous replay input storage

- Date: 2026-12-27 JST
- Tested commit: 91bd18798587e8815eaad2b16ec95bf1985e96a6
- Base: origin/main at 54fbdcf61431ab78553483f806964233d7c11c4b
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized test profile. Two Cargo build jobs, dev and test debug information disabled, one Rust test thread. RAM and CPU stayed within the 85% and 90% admission limits at each launch.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test -p elnath_sim --all-targets` | 514 | 0 | 19 ignored by the harness, including the two cases below |
| `cargo test -p elnath_sim --test sim_perf --test session --no-run` | pass (exit 0) | — | build only |
| `sim_perf alternating_session_storage_allocations --exact --ignored --nocapture` (built test executable) | 1 | 0 | 8 filtered out |
| `cargo test -p elnath_sim --test session full_recording_accepts_holds_and_rejects_changes -- --ignored --exact` | 1 | 0 | 13 filtered out |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0), session schema 1, 4,194,304-byte cap | — | — |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), zero findings | — | — |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | — | — |
| `git diff --check` and `git diff --check origin/main..HEAD` | pass (exit 0 each) | — | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | exit 1, generated lines and symbols changed | index refresh deferred to rollup |

## Performance pass

The same seed 8 region and one actor alternated +1 and −1 mm X moves for 10,000 ticks. The baseline used the original production code at the base SHA with the measurement harness added locally. The thread-local heap counter includes reallocations. Subtracting the calls in an identical plain `Simulation::step` run isolates the cost of recording. Both authorities ended with equal state digests.

| Measurement | Original | Contiguous |
|---|---:|---:|
| Storage allocation calls | 10,013 | 26 |
| Plain simulation elapsed | 12.240295 s | 12.288315 s |
| Journal elapsed | 12.159546 s | 12.081808 s |
| Journal elapsed per tick | 1,215.95 µs | 1,208.18 µs |
| Test process CPU (kernel + user) | 24.437500 s | 24.359375 s |

Recording allocations fell **99.74%**. Each of the last 1,807 changed frames matched the plain tick's allocation count. `changed_frames_use_only_reserved_storage` also measured zero allocation calls across pre-reserved 16, 0, 1 and 4 input appends. Windows GetProcessTimes measured the whole filtered test process including both runs. Elapsed times come from Rust Instant around each loop. These single debug samples establish no speedup. Loading decodes one temporary input vector at a time. The allocation claim covers recording only.

## Callers checked and byte compatibility

`schema_one_session_bytes_and_digests` compares complete compact Schema 1 documents against the original field order and digest pins, then verifies and re-saves each file byte for byte. The six accepted ticks cover an initial empty frame, ordered movement, activation at tick 2 inside a hold, release and held gathering. A rejected oversized move leaves the digest unchanged.

| Actors | JSON bytes | Original and current session digest |
|---:|---:|---|
| 1 | 343 | `93a90eb9b2fb1a952c4a4d07001dc69721b4e86219298ebc8dc690cc58dfebaf` |
| 4 | 394 | `35b461ab5dd1ca4113a3dfd5bfa340b470949c7046856944e8edfcd437ff6b39` |
| 16 | 606 | `57d3e05768d87d17fb57ef6ea5ebeb884b03f9c2be02200e83fcc9374556adfa` |

At 16,384 entries the next change was refused without mutation and a hold advanced to tick 16,385. Both versions produced session digest `0ab886295b77b85e0eada8d1fd8d94a6e11a70e5e6cdb3c508b396b8ea18bf19`. The 496,993-byte document matched the original `elnath_core::digest(&bytes)` pin `9e47b0bd4671c06b66d232476cddefb99a866a9d2a6fd06397dfb9a1cff3d831` (BLAKE3 over the JSON byte array). Verified replay reproduced the file exactly.

## Good coding practices and limitations

The existing region and Atlas authorities still accept or reject each step before the journal appends it. The clean-room offsets and values design takes its layout idea from Arrow GenericListBuilder and adds no dependency. Serialization borrows slices and preserves field ordering and omission rules. Deserialization retains Schema 1 object validation. The session suite covers the headless `elnath_journal` CLI, malformed input, tampering, limits, checkpoints and late activation in both modes. The separate terminal and desktop save formats are unchanged. No graphical client, GPU timing or human playtest was run for this headless change.

Across 35 harnesses and the two separate runs, 516 distinct tests passed and none failed. The remaining 17 ignored tests cover long terrain, wildlife, trade, race, world generation and digest sweeps plus opt-in Atlas, routing, resident and market profiles.

Refresh the architecture map, feature catalog, systems list and backlog at rollup. Independent blind review of the final branch head remains a rollup prerequisite.
