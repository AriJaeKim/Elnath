# Photo input isolation, motion replay and chase camera collision

- Date: 2026-12-26 JST
- Tested commit: 6802fe5811402aac0c43e38851e71dd1a8cfed9f
- Base: origin/main at be88d90c11d812576fbecb6cf4a1f5418fc76b0a
- Host: Windows 11 Pro, Ryzen 7 7800X3D, CPU only, unoptimized debug profiles with debug symbols disabled

## Commands

Cargo ran with an empty `RUSTC_WRAPPER` and two build jobs. The CPU guard stopped the first motion QA build at 96.1% host CPU before tests ran. The retry used four logical processors and the same two build jobs. The highest sampled RAM use during the successful checks was 74%.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | — | — |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | — | — |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- framing:: panels::focus` | 27 | 0 | 0 ignored, 856 filtered out |
| `cargo test --locked -j 2 -p elnath_client --test motion_qa` | 3 | 0 | 8 ignored, require Vulkan and a desktop session |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- gameplay_boom_sweep --nocapture` | 1 repeat | 0 | 882 filtered out |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | — | — |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 58 assets | — | — |
| `git diff --check` and `git diff HEAD^ HEAD --check` | pass (exit 0 each) | — | — |
| `python -I -B tools/generate_architecture_map.py --check` | — | fail (exit 1), stale map | — |

## Callers checked

- Focus reads input in Bevy PreUpdate. The photo rig toggles in Update. With a slot equipped and the panel open, Backspace on entry, during reset and on exit preserved the loadout, journal entries and tick-matched simulation digest against a control. Backspace cleared the slot after exit.
- Motion QA uses the same `elnath_net::load_atlas` as the solo client. Separate revision 1 and legacy revision 0 CPU tests compared every visited region digest on each of 1,320 ticks, restored one run at tick 601 and matched the final atlas digest and save bytes.
- Gameplay `follow` uses the shared house bounds, Bevy 2D ray casts and an independent boom spring. The test drove wall entry, a lateral dodge, photo return and recovery at 30, 60 and 144 Hz with 250 ms hitches. The eye stopped at 0.30 m for a padded face at 0.50 m. A second case put the physical face at 0.50 m. Transforms stayed finite and the camera recovered monotonically to 4 m without overshoot.

## Performance

The same CPU test swept 64 directions 64 times from spawn at 4 m. The original sampler took 657.2869 ms (160.47 µs/query) and the ray casts took 11.3845 ms (2.78 µs/query). Both recorded zero thread-local heap allocations in the loop. These are single debug runs under varying host load. They measure the collision query only.

## Limitations

No hidden GPU capture or human playtest ran. GPU frame time, visible camera comfort and the 1,200 captured motion samples remain unverified. The slice file boundary excludes the shared indexes. Refresh the architecture map, feature catalog, systems list and backlog at rollup. Independent review is pending.

## Review Fix Verification

Tested commit `6c57f1f2e8e283882a2babfaba1b15e5d2038cfe` on 2026-12-26 JST. The client has only a binary target for unit tests. Cargo used two build jobs, an empty Rust compiler wrapper and no dev or test debug symbols. Host load guards interrupted earlier builds. The completed runs peaked at 69% sampled RAM.

| Check | Result |
|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- framing:: panels::focus` | 31 passed, 0 failed, 0 ignored, 856 filtered out |
| `cargo test --locked -j 2 -p elnath_client --test motion_qa` | 3 passed, 0 failed, 8 ignored, 0 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --bin elnath_client --tests -- -D warnings` | Exit 0, 0 warnings |
| `cargo fmt --all -- --check` | Exit 0, 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | Exit 0, 0 findings |
| `git diff --check` | Exit 0, 0 whitespace errors |

- **Wall collision and yaw.** The 15 cases cover 0.31, 0.38, 0.45, 0.46 and 0.60 m gaps with the boom pointing away, along and toward the wall. Away retained 4 m, along retained at least 0.60 m, and toward stopped 0.10 m before the physical face. All preserved the shoulder aim. A separate coincident-eye test preserved the requested yaw. The earlier 0.30 m result for a padded face at 0.50 m is now 0.60 m.
- **Customizer exit.** A clear orbit restored the exact gameplay pose. An obstructed orbit recovered continuously through the 320 ms handoff and reached 4 m without overshoot.
- **Photo Mode.** Holding orbit and zoom arrows while walking preserved chase yaw and distance on entry, during use and on exit. The replay matched the control.
- **Zoom.** Reducing requested reach from 8 m to 4 m at a 2 m wall limit kept 2 m of effective reach even with zero elapsed time.

The eight ignored tests require Vulkan and a desktop session. No GPU capture or human playtest ran. The architecture map check still reports a stale shared index, deferred to rollup.
