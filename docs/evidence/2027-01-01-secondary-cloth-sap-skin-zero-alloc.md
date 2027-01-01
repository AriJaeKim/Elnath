# Client PR 1 — swept cloth and skin scratch

Tested implementation `64687040b1dae7daa8bfa448fed0277dda801f33` on `origin/main` at `b2980d19f5f0cbc1f997d7f88d73173a924c9003`, January 1, 2027 JST. Windows, CPU, unoptimized test profile.

The [December 31 change](2026-12-31-cloth-ccd-sap-and-skin-zero-alloc.md) already supplied an x sweep, cached normals and warm gameplay scratch. This change skips unused sorts, reuses the outer-sheet index between inner sheets, retains unchanged end normals across response passes and reserves skin scratch at binding. The nine frozen QA transforms are inline.

## Ordered contacts and normal bits

`swept_candidates_match_index_order_including_ties_and_restarts` compared 144 ordered candidate lists with direct ascending-index box tests. Two sets of bounds took two sorts and zero allocations. Inputs included equal lows, signed zero, exact slack, NaN endpoints, y separation and every restart index. `swept_sheet_reuses_one_sort_until_its_bounds_change` exercised five layer combinations with three sorts. Moving the sleeve out of range left two checks and two sorts in the next substep.

`cached_sweep_normals_match_fresh_bits_after_shared_node_moves` checked both windings and both endpoints on all 462 procedural faces before a shared scarf node moved, after invalidating its incident faces and after advancing the start pose. All comparisons used `f32::to_bits`.

`sweep_and_prune_matches_the_all_pairs_pass_bit_for_bit` ran 240 steps per motion. The reference scans each remaining outer face in index order, recomputes normals on access and refreshes all boxes on escape. Both paths share the coarse sheet rejection, CCD and response code. Each step compared the complete interleaved sequence of pass numbers, outer/inner face IDs, CCD kinds, four node IDs and hit decisions. Node position and previous position bits, serialized stats, pin lag bits, put-backs, calls and hits matched. The test disables the separate end-of-substep audit.

| Motion | Ordered pairs | Vertex–face calls / hits | Edge–edge calls / hits | Box checks, scan / SAP | SAP step allocations |
|---|---:|---:|---:|---:|---:|
| Walk | 0 | 0 / 0 | 0 / 0 | 179,676 / 147,146 | 0 |
| KneeLift | 3,958 | 603 / 2 | 715 / 7 | 1,576,890 / 1,056,208 | 0 |
| ArmRun | 88,248 | 44,891 / 1,857 | 14,827 / 2,504 | 2,752,623 / 2,020,150 | 0 |
| ArmDodge | 140,184 | 53,285 / 4,197 | 24,741 / 8,057 | 2,521,533 / 1,524,245 | 0 |
| Total | 232,390 | 98,779 / 6,056 | 40,283 / 10,568 | 7,030,722 / 4,747,749 | 0 |

The box counter includes both `pair_layers` and `sweep_pass`. Ordered pairs count only `sweep_pair` visits. The test reserves its event recorder outside the measured `Cloth::step` call. The separate seeded volley reported `2743 shots, tunneled 2743 -> 0, 5699 CCD calls`. The 32.47% reduction compares box checks against the direct scan. No frame-time gain over the base was measured.

The separate `swept_contact_on_moving_layers` audit retained the existing residual crossings over 240 steps per motion. Walk and KneeLift ended with zero, ArmRun with 5 and ArmDodge with 27.

## Skin update

`render::animate` calls `Skin::update`. The rigged cloth fixture exercised this update directly in `a_warm_skin_update_never_allocates` and `skin_reuses_bound_buffers_bit_for_bit_across_pauses_and_hitches`. Each compared a fresh-scratch control with the bound buffers for 70 warm-up and 50 measured frames. The second fixture alternated repeated timestamps with four-step catch-up frames. The two scratch pointers and capacities remained unchanged from installation through all 120 frames of each reuse run. All 18,400 measured shader offset components (100 × 46 × 4) matched the controls bit for bit.

```text
skin update allocations over 50 frames (hitches=false): 300 -> 0, 46 offset rows/frame
skin update allocations over 50 frames (hitches=true): 275 -> 0, 46 offset rows/frame
```

`crate::heap::allocs` counts allocation and reallocation calls on the test thread around the update. The control discards the two scratch vectors each frame. Its counts are synthetic, not measurements of the base commit. The window ends before Bevy's undrained asset-event queue grows again. It excludes installation, clock seeding, QA trace recording and mesh upload.

## Verification on the implementation commit

Set `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=2`. The test run also set `RUST_TEST_NOCAPTURE=1`. All five commands exited 0. The map output below omits the absolute checkout prefix.

| Command | Output |
|---|---|
| `cargo fmt --all -- --check` | No output |
| `cargo test -p elnath_client --bin elnath_client secondary -- --test-threads=2` | `test result: ok. 268 passed; 0 failed; 4 ignored; 0 measured; 1331 filtered out; finished in 506.92s` |
| `python -I -B tools/generate_architecture_map.py --check` | `docs\ARCHITECTURE_MAP.md is current` |
| `python -I -B tools/audit_privacy.py` | `privacy audit OK: 0 findings across tracked files.` |
| `git diff --check origin/main..HEAD` | No output |

Local test stdout SHA-256 was `a445ad7f602afe83c80067f5f3dab7af29a669c58164d5962336131f83ade8d8`. The four ignored benchmarks were `spring_cost`, `authored_step_cost_at_the_node_cap`, `cloth_cost` and `advance_cost`. The suite reported fallback for two unavailable VRM files. No release timing, GPU run or human playtest.
