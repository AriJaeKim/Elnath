# Secondary physics & soft-tissue perf L6: LOD-gated soft tissue, sleeping/far cloth upload skip, and zero-alloc sleeping XPBD

- Date: 2026-12-25 JST
- Tested commit: `a79675a6fa6217aea81487f352eef87c66262b2c`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows 11 (`primary Windows 11 desktop`), AMD Ryzen 7 7800X3D, debug build, CPU-only checks (`CARGO_BUILD_JOBS=4`, `--test-threads=4`, `_LINK_=-DEBUG:NONE`, `RUSTC_WRAPPER=""`).

## Changes

- **Perf #5 (`crates/elnath_client/src/secondary/soft_tissue.rs`):**
  - CPU-path soft tissue (`!part.gpu`) detects medium/far LOD state via both `Mesh3d` tier-handle swaps (`mesh_lod`) and camera distance hysteresis (`LOD_FAR_M = 16 m` / `LOD_NEAR_M = 14 m`). On entering medium/far tier, restores neutral rest positions once (when non-neutral), skips mesh vertex-buffer rewrites while far, and skips the solver when all parts are CPU-path far; resets the solver cleanly on returning to near tier.
  - Added settle-and-sleep gating (`SETTLE_S = 0.25 s`, `STILL_SHIFT_M` / `STILL_TURN_RAD` quiet window) for both CPU-path and GPU-path (`Silk`) soft tissue, skipping redundant `ShaderBuffer` re-uploads and solver steps while asleep and waking immediately on motion (with exact single-frame `dt` via `Clock::hold_at`) or whenever `soft.far` or any CPU part's `far_gated` LOD/swap state flips, and blocking sleep-skip whenever any CPU part is stale against its current target (neutral when far, live `soft.shown` when near).
  - Replaced per-frame `Vec<Transform>` pose collection with a stack `[Transform; FRAMES]` array and reused `Clock::advance_into`.
- **Perf #7 (`crates/elnath_client/src/secondary/cloth.rs`):**
  - Skipped redundant 19-pass `reseed` passes in `Cloth::prepare_display` when held far (`> 11 m`) and anchors remain within the quiet threshold.
  - Skipped display `project_faces` in `Cloth::prepare_display` when asleep and settled.
  - Cached the presented display generation and inverse root transform inside `Cloth` so `Cloth::present` skips `Assets<Mesh>::get_mut` (GPU vertex-buffer uploads) and `smooth_normals` (`acos`-heavy angle-weighted normal rebuilds) while asleep or held far with unchanged pose, resuming immediately on wake or motion. Test-only upload/reseed counters are guarded with `#[cfg(test)]`.
- **Perf #11 (`crates/elnath_client/src/secondary.rs`, `crates/elnath_client/src/secondary/spring.rs`, `crates/elnath_client/src/secondary/clock.rs`):**
  - Added local sleep (`SETTLE_S = 0.25 s`) and distance hold (`> 11 m` via `cloth::holds`, easing joint deltas toward `bind` with `HOLD_EASE_S = 0.3 s` and reseeding the clock/pair history on return from hold) to `--secondary xpbd` (`spring::Owned`), with both sleep and distance hold disabled during active QA captures (`!capturing`).
  - Replaced all 5 per-frame `Vec` allocations inside `spring::Owned::frame`/`evaluate` (`anchors`, `source`, `inputs`, `globals`, `output`) plus `Clock` step buffers (`Clock::advance_into` / `hold_at` / `would_discontinue`) with pre-allocated reusable scratch buffers (`Scratch`, `Sleep`).
  - Note on file scope: `secondary/spring.rs` and `secondary/clock.rs` are internal submodules of `secondary.rs` where the `--secondary xpbd` solver and its per-frame `Vec` allocations reside; no files outside `crates/elnath_client/src/secondary*` were modified.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary -- --test-threads=4` | 155 | 0 | 2 ignored (`spring_cost`, `cloth_cost` release benchmarks) |

Earlier run on `792156a68a6c93af59855a7adb70449f1350603d` also passed `hem_contact_leaves_jump_and_walk_digest_unchanged` (1/1) and `every_tier_moves_with_the_live_soft_tissue_offsets` (1/1).

New targeted unit tests included in the 155 passing `secondary` tests:
- `secondary::tests::xpbd_chains_sleep_hold_wake_and_allocate_zero_heap_once_warm` (verifies `heap::count()` == 0 across 60 sleeping ticks, 60 awake moving ticks, and 60 far-held ticks; verifies immediate wake on motion and wind gust, clean return from > 11 m hold, and active QA capture disabling both sleep and far hold)
- `secondary::cloth::tests::sleeping_and_far_cloth_skip_gpu_uploads_normals_and_redundant_reseeds` (verifies 0 heap allocs, 0 GPU vertex uploads, 0 normal rebuilds when asleep/far, 0 redundant reseeds when held far, and immediate wake on motion)
- `secondary::soft_tissue::tests::cpu_soft_tissue_restores_neutral_once_on_far_lod_and_resumes_on_near` (verifies one-time neutral restore and 0 uploads on both camera far distance and swapped `Mesh3d` LOD handle, plus seamless resume on near return)
- `secondary::soft_tissue::tests::gpu_soft_tissue_sleeps_without_buffer_uploads_and_wakes_on_motion` (verifies 0 `Assets<ShaderBuffer>` writes during resting/sub-threshold jitter and immediate wake on motion)
- `secondary::soft_tissue::tests::mixed_gpu_cpu_avatar_restores_biased_cpu_offsets_when_returning_near_while_asleep` (verifies mixed GPU+CPU avatar holding hip flexion at 20 m until asleep immediately wakes and rewrites the CPU mesh with non-`REST` biased offsets matching the live solver when the camera returns to 5 m while motionless)

## Callers checked

- `secondary::register` -> `spring::register`, `soft_tissue::register`, `load`, `restore`: exercised by `secondary::tests::*`, `secondary::spring::tests::*`, `secondary::soft_tissue::tests::*`, and `live::tests::locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged`.
- `secondary::render::animate` -> `Cloth::set_camera_distance`, `Cloth::step`, `Cloth::prepare_display`, `Cloth::present`: exercised by `secondary::render::tests::cloth_panels_follow_studio_rim_reset_and_pose_visibility` and `secondary::cloth::tests::*`.
- `mesh_lod::MeshLodPlugin` + `soft_tissue`: exercised by `cpu_soft_tissue_restores_neutral_once_on_far_lod_and_resumes_on_near` and `mixed_gpu_cpu_avatar_restores_biased_cpu_offsets_when_returning_near_while_asleep`.
- Replay/journal isolation: presentation-only changes; `locomotion_and_secondary_motion_leave_jump_and_walk_digest_unchanged` passed at `a79675a6fa6217aea81487f352eef87c66262b2c`.

## Limitations

- CPU unit tests only; no Vulkan GPU run (`--qa-suite`, `--render-qa`, `--motion-qa`, `--smoke`) was executed on this slice, per task instructions.
- No human playtest was performed; visual transitions across LOD distance thresholds and sleep/wake boundaries have not been visually reviewed in-engine.
- `sccache` dropped connections intermittently (`os error 10054`) on the host during concurrent builds; verification commands ran with `RUSTC_WRAPPER=""` and `_LINK_=-DEBUG:NONE`.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally not edited on this slice and will be synced at wave rollup.
