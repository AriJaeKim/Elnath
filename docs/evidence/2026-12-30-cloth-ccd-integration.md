# Tight-inclusion CCD between cloth layers

- Date: 2026-12-30 JST
- Tested commit: 6c6bfec6566146400165db4e740855418dd14b14
- Base: main at f31544ede84639d7cc737737aadcf90433847c76
- Host: Windows 11, AMD Ryzen 7 7800X3D, CPU tests, debug profile (timings with `elnath_client` at `opt-level=3`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 235 | 0 | 2 ignored by their own attributes; 1129 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client --config "profile.test.package.elnath_client.debug=0" --config "profile.test.package.elnath_client.opt-level=3" secondary::cloth::tests::swept_ -- --test-threads=1 --nocapture` (3 runs) | 5 per run | 0 | 1361 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `rustfmt --edition 2024 --check crates/elnath_client/src/secondary/cloth.rs` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `git diff --check f31544ede84639d7cc737737aadcf90433847c76` | pass, exit 0 | 0 | 0 |

`elnath_client` has no library target, so `--lib` fails with "no library targets found"; `--bin elnath_client` replaces it. The `debug=0` override applies only to the timing runs.

## What runs

`Cloth::substep` ends with `Cloth::sweep_layers`, after the body and tether passes. Swept face boxes cull pairs. A vertex or edge pair reaches `vertex_face_ccd` or `edge_edge_ccd` only if it changed sides during the substep. Outer face boxes are refreshed after each inner sheet that pushed. Outer vertices are tested against inner faces, inner vertices against outer faces, and outer edges against inner edges, in the fixed layer order. The query uses a 0 m separation, a 0.1 mm tolerance and 128 iterations; an unresolved query counts as a hit. A CCD query with a non-finite start or end coordinate is skipped. Non-finite heights, weights, normals, depths and travel move nothing.

A node moves by depth times its weight over the sum of squared yielding weights. Below 0.01 for that sum, the push and the velocity match fade out, and no push exceeds 35 mm at unit hip scale.

## Contact quality

Seeded volley of 4,096 shots at one fixed face, of which 2,743 end behind it with the discrete contact (`Cloth::separate`) alone: 2,743 tunneled without the swept pass, 0 with it, in 5,699 CCD calls.

Moving layers, 240 steps at 120 Hz. The count is crossings present at the end of a substep that happened during it, with the full solver running. "Without" disables only the swept push.

| Fixture | Without | With | CCD calls per step | Swept pass per step, µs (3 runs) |
|---|---|---|---|---|
| Walk | 0 | 0 | 0.0 | 6.6 |
| Knee lift | 72 | 3 | 6.9 | 21.6 – 24.7 |
| Arm run | 6,804 | 432 | 102.9 | 291.7 – 309.6 |
| Arm dodge | 8,451 | 1,525 | 122.4 | 341.8 – 425.8 |

The counts were identical in all three runs. The slowest figure is 5.1% of the 8.33 ms step at 120 Hz. The solver chose its cadence (240 or 480 Hz) from anchor speed; the mix was not recorded.

The previous revision (8925bd11) left 351 on the arm run and 1,311 on the arm dodge. It had no push limit, so a contact next to a pin could move a free node by metres, and it culled against face boxes from before any push. Which change accounts for the increase was not isolated.

Fade thresholds, measured at 1b40bc42 before the rebase and the non-finite endpoint guard and not repeated, with leftover crossings for arm run and arm dodge and the arm swing body residual (test limit 0.01 mm):

| Threshold | Arm run | Arm dodge | Residual, mm |
|---|---|---|---|
| 0.25 | 512 | 2,207 | 0.0365 (fails) |
| 0.04 | 451 | 1,832 | 0.0001 |
| 0.01 (used) | 432 | 1,525 | 0.0000 |
| 0.0025 | 438 | 1,578 | 0.0003 |
| 0.000001 | 423 | 1,526 | 0.0001 |

Running the swept pass before the body and tether passes was also measured, on an earlier uncommitted version without the changes above: it left 1,694 crossings on the arm run and 3,894 on the arm dodge, so it runs after them.

## Unit tests added in `secondary/cloth.rs`

- `a_fast_outer_node_cannot_tunnel_through_an_inner_face`: the discrete pass leaves the node behind the face; the swept pass keeps it in front.
- `a_fast_node_that_misses_the_face_passes_cleanly`: no hit and no movement.
- `swept_contact_catches_crossing_edges_and_a_poking_inner_vertex`
- `swept_contact_stops_every_tunnel_of_a_seeded_volley`
- `swept_contact_on_moving_layers`: fewer leftover crossings than without the push on knee lift, arm run and arm dodge, and none either way on walk.
- `a_contact_on_a_face_beside_its_pins_stays_bounded` and `a_contact_on_an_edge_beside_its_pin_stays_bounded`: at a free weight of 0.002 the push is under 6 mm, the speed gained stays under 1 mm per substep and the tether holds. These were not run against the previous code.
- `a_lone_free_node_is_never_pushed_past_one_step_of_travel`
- `swept_contact_ignores_non_finite_geometry`: corrupts the start or the end of each corner. Before the endpoint guard, a NaN start on an inner corner with finite speed moved the free tip from z = -0.02 m to 0.003 m.
- `swept_contact_sees_a_layer_where_an_earlier_push_left_it`

## Performance and coding practice

The new buffers (`from`, `queried`) are reserved when the panels are woven, and the existing no-allocation tests pass. Culling and the sidedness check run before any CCD query. The pass reads only solver state, so it adds no nondeterministic input. It reuses the existing box helpers and `ccd.rs`; no dependency was added.

## Callers checked

`Cloth::substep` is the only caller of `sweep_layers`, and `Cloth::step` is the path into it. The `secondary::` tests exercise both, including the existing layer-order, body-clearance, sleep and allocation tests. Both CCD functions now have a production caller, so their `dead_code` expectations are removed.

## Limitations

- Crossings remain at the end of some substeps, most on the arm dodge. `separate` and the end-of-step layer fit still run and were not changed.
- A contact carried almost entirely by pinned nodes is only partly corrected.
- The swept pass runs after the body and tether passes, so its push can leave a small body or tether error until the next substep. The existing body-clearance tests pass; no new test isolates this error.
- Layers yield in one direction, and self contact within a layer has no swept test.
- Timings come from a shared, loaded host with dependencies at the default dev profile. No release build was measured, and the full solver step time was not measured with or without the pass.
- No GPU run and no human playtest. Cloth panels need a local sidecar, and no shipped rig has one.

- **Rebase onto main:** Rebased onto `d461beed368f6d4f8936ec732afb95d6890ba59a` (disjoint from `secondary/ccd.rs` and `secondary/cloth.rs`); rebased code commit `5c6eea374f289edaa08544139b6c4e03b6a4dbc9` is byte-identical in those files to tested commit `6c6bfec6566146400165db4e740855418dd14b14` (235/0/2 passed; Rust tests not rerun after rebase).
- **Rebase onto PR #191:** Rebased onto `2517d85b66b4cc64d5a8c2a5e7e61ac99664dd49` (disjoint from `secondary/ccd.rs` and `secondary/cloth.rs`); rebased code commit `b750cf3881d5defd32ad3ff86754bf1d3485569a` is byte-identical in those files to tested commit `6c6bfec6566146400165db4e740855418dd14b14`.
