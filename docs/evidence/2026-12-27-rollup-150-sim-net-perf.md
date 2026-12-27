# Simulation and netcode verification · 2026-12-27 JST

Integration commit `34ebce5a9192eb2cc37046bb3a8ebd45b9236370` on
`ba28780574536b96a15bd3218d853ee8c43d525e`. The following commit adds only this report.
The integrated `crates` tree is `79fbfd9c7948322dc6716f946d23b8a5d97dbe47`.

| Reviewed slice | Remote tip at integration |
|---|---|
| [M2-3 buffered gossip](2026-12-27-sim-m2-buffered-gossip-lists.md) | `e0f09e2e7c2c928e8c2e2ff18fd23728078c0402` |
| [Polymath 4.4 replay storage](2026-12-27-sim-polymath44-contiguous-replay-storage.md) | `727fd8e1a7848e4e0699611e9d93a313a56ba529` |
| [149-D neighbourhood sweep](2026-12-26-sim-149d-576-region-world-sweep.md) | `d037376b88ed7d973e5f82364aba298ca93acf40` |
| [M2-4 incremental rooms](2026-12-27-net-m2-incremental-aoi-rooms.md) | `22b423181030b6b5bec44a163e6b0c5538afd1e7` |

## Disconnect during a crossing

The unguarded server panicked with `Entity despawned` in `Cells::watch` at
`server.rs:899` when the link vanished before the actor entered a new cell.
The reproducer used `cargo test -p elnath_net --lib aoi_despawn_during_cell_crossing`.
The test confirms a real cell crossing and accounts for moving residents.

`aoi_despawn_during_cell_crossing_preserves_view_until_vacate` passed in the
combined suite. It seats a link, despawns it, moves the actor across a cell
boundary and calls `publish` before `links`. The missing entity check precedes
any view replacement or viewer delta. All nine old subscriptions retain one
viewer until cleanup. After `links`, the seat is disconnected, each cell's
counts match the current resident positions with zero viewers, and the
retirement queue is empty.

## Combined checks

Windows, CPU only, clean integration worktree. Cargo ran sequentially with
`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1` and `RAYON_NUM_THREADS=2`.

`cargo test -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets`

| Crate | Passed | Failed | Ignored |
|---|---:|---:|---:|
| `elnath_core` | 113 | 0 | 0 |
| `elnath_net` | 253 | 0 | 12 |
| `elnath_sim` | 518 | 0 | 20 |
| `elnath_worldgen` | 81 | 0 | 4 |
| **Total across 78 targets** | **965** | **0** | **36** |

The two replay tests below are included in the ignored count above.
Both passed separately with exact filters, bringing the total to 967 passed and 34 still ignored. The other seven ignored
`sim_perf` tests are unrelated profiles and long-running soaks.

| Check | Result |
|---|---|
| `cargo test -p elnath_sim --test sim_perf -- --ignored --exact alternating_session_storage_allocations --nocapture` | 1 passed, 0 failed, 8 filtered out |
| `cargo test -p elnath_sim --test session -- --ignored --exact full_recording_accepts_holds_and_rejects_changes` | 1 passed, 0 failed, 13 filtered out |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass |
| `python -I -B tools/generate_architecture_map.py --check` | Current |
| `python -I -B tools/audit_save_compat.py` | Pass, session Schema 1, 4,194,304-byte cap, protocol 13 |
| `python -I -B tools/audit_privacy.py` | Zero findings |
| `python -I -B tools/audit_provenance.py` | Pass, 898 crates and 60 assets |
| `python -I -B tools/audit_locales.py` | Zero errors |
| `git diff --check` and `git diff --check origin/main HEAD` | Pass |

## Interpretation and limits

- The sparse gossip fixture measured 1,536 exact distance checks versus 195,840
  (99.22% fewer). The preallocated dense fixture made zero heap requests.
  Differential tests check hearing, ring contents, Schema 1 bytes and digests.
- The replay baseline recorded 10,013 storage allocations. The combined
  10,000-frame test recorded 26 (99.74% fewer), with no additional
  allocations for the last 1,807 frames. The full-limit test checks holds,
  rejection of a new change after 16,384 entries and byte-identical re-save.
- The room fixture kept 25 live rooms after recycling across 2,048 crossings
  with a highest room ID of 34. The slice measured zero allocations in the
  warmed paths. Its single debug intra-cell timing of 1.002 → 0.947 µs shows
  **no measurable regression**. The integration run checks correctness and
  allocations without drawing a new timing conclusion.
- The default flooded 3×3 fixture passed. The separate ignored 576-region
  sweep found 563 passes and 13 missing interior ore samples across 12 seeds
  on the slice. The sweep excludes the outer ring and does not attempt
  gathering. The README separates this known failure from the two-day soak.
  Neither release test was rerun here. World generation is unchanged.
- No live PostgreSQL, extended WAN stress, GPU or human playtest ran.

## Local log SHA-256

| Run | Digest |
|---|---|
| Unguarded crossing reproducer | `a0ca9f144e4240d706696d77923e9b969a6f077670256ee6ac8ed76e08f2ca57` |
| Four-crate suite | `474afa49f40d9308f3baca94fa575b8a842de1cad1f801654595a20c707ea639` |
| Recording allocations | `6cf0857d57d0def998f27a56a4c896fd721f4f91d1754a206565a55b68729233` |
| Full recording | `48dfb8c76a9c8977cc520f9335f30019272dc675652e6a964b1d8f61d3451587` |
