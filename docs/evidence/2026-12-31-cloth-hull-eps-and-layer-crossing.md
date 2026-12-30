# Cloth substep layer crossings and double-sided hull normals

- Date: 2026-12-31 JST
- Tested commit: a92bc795026f9aca18a2bc9dbdc21f5459033d19
- Base: main at 9921e82acc4575ec7386bd6a2a381ae2d91040a1
- Host: Windows 11 desktop, CPU only, debug profile (timings with `elnath_client` at `opt-level=3`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --tests -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 252 | 0 | 3 ignored by their own attributes; 1236 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client --config "profile.test.package.elnath_client.debug=0" --config "profile.test.package.elnath_client.opt-level=3" secondary::cloth::tests::swept_ -- --test-threads=1 --nocapture` (3 runs) | 5 per run | 0 | 1486 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |

## Layer crossings

The swept pass pushes once. Pairs that still cross then have their free nodes put back where the substep started, at rest, repeating until a pass moves none. Where a crossing remains, pins go back too. A node that has not moved cannot have changed sides.

The swept pass and its audit now test pinned outer vertices. Before this, a pin passing through the inside of an inner face was neither counted nor put back.

Moving layers, 240 steps at 120 Hz. The count is crossings present at the end of a substep that began during it. "Push only" is the tested commit with the two put-back loops disabled by a temporary edit (one run, not committed), so both columns use the same audit.

| Fixture | Pass off | Push only | With put-back | CCD calls per step, push only → put-back | Put back per step, free / pins | Swept pass per step, µs, push only | with put-back (3 runs) |
|---|---|---|---|---|---|---|---|
| Walk | 0 | 0 | 0 | 0.0 → 0.0 | 0 / 0 | 10.8 | 9.5 – 9.9 |
| Knee lift | 40 | 2 | 0 | 6.2 → 8.0 | 0.03 / 0 | 38.7 | 39.5 – 47.9 |
| Arm run | 7,010 | 510 | 0 | 108.4 → 409.0 | 4.00 / 1.98 | 500 | 1,421 – 1,534 |
| Arm dodge | 8,877 | 2,293 | 0 | 141.5 → 483.5 | 10.35 / 5.76 | 648 | 2,304 – 2,312 |

Counts, pin lag and pass counts were identical in all three runs. "Put back" counts node moves, not pairs. The seeded volley is unchanged: 2,743 shots, 0 tunneled, 5,699 CCD calls.

## Pin lag and worst cases

Pin lag is the distance between a held pin and its anchor target in that substep. A rollback pass is one repeat of the swept pass after the pushing one. A step is one 120 Hz `Cloth::step` of two or four substeps.

| Fixture | Largest pin lag, mm | Longest run of substeps holding one pin / substeps in the run | Most rollback passes in a substep | Slowest swept pass, ms | Slowest step, ms | Push only: slowest pass / step, ms |
|---|---|---|---|---|---|---|
| Walk | 0 | 0 / 480 | 0 | 0.02 – 0.03 | 1.7 – 2.7 | 0.02 / 1.7 |
| Knee lift | 0 | 0 / 480 | 2 | 0.7 – 1.0 | 3.8 – 5.0 | 0.31 / 4.2 |
| Arm run | 157.4 | 11 / 868 | 5 | 7.3 – 8.1 | 23.1 – 27.9 | 1.7 / 10.0 |
| Arm dodge | 53.4 | 273 / 480 | 4 | 3.0 – 3.4 | 7.7 – 8.8 | 1.0 / 4.8 |

- A held pin returns to its anchor target in the first substep that does not hold it, so up to the lag above closes in one substep.
- The arm dodge ran two substeps per step, so 273 substeps is about 1.1 s of its 2 s with one pin held every substep.
- The slowest arm-run step is about three times the 8.33 ms step budget. The slowest arm-dodge step is at or just past it.
- No test bounds the lag, the hold or the step time. Bounding them is open in the backlog.

## Hull normals

`upload_surface` treats a summed welded normal with a squared length of `silk::HULL_NORMAL_EPS_SQ` (1e-12) or less as cancelled, the constant `silk::deduplicated_hull_normals` uses. Each vertex then keeps its shading group's normal.

## Tests

- `swept_contact_on_moving_layers` requires 0 crossings on every fixture and prints the figures above.
- `a_pinned_outer_vertex_crossing_a_face_is_seen_and_put_back`: a pin sweeps through the inside of a stationary skirt face. The audit counts it without moving it, and the swept pass puts the pin back.
- `put_back_moves_pins_only_once_free_nodes_are_not_enough`: `lift` under each response. A dry run moves nothing, `PutBackFree` leaves the pin, `PutBackAll` returns it.
- `a_crossing_no_push_can_undo_is_put_back`: an inner corner through an all-pinned face. The push cannot act; the corner returns and the pins do not move.
- `double_sided_authored_hull_normals_do_not_normalize_rounding`: a curved sheet drawn twice, the back with winding `(c, b, a)`. Every vertex keeps its own side's normal, and at least one pair leaves a non-zero sum to reject.
- The two bounded-push tests near pins and `a_lone_free_node_is_never_pushed_past_one_step_of_travel` call `sweep_pass`, the pushing pass alone, which is what they measure.
- `authored_hull_normals_stay_welded_across_a_hard_edge` shares its upload harness with the new hull test.

## Performance and coding practice

The put-back reads the existing `from` buffer and allocates nothing; `material_steps_need_no_heap_even_on_first_contact` and `steps_and_display_never_allocate_once_warm` pass. It reads only solver state and runs in a fixed order, so it adds no nondeterministic input. Each repeat follows a pass that put at least one more node back, so the loops end. No dependency was added.

## Callers checked

`Cloth::substep` calls `sweep_layers`; the `secondary::` tests reach it through `Cloth::step`. `present_authored` calls `upload_surface`, which the two hull-normal tests call directly.

## Limitations

- The guarantee covers crossings that begin during a substep. A crossing already present at its start, or made by the end-of-step body fit and layer fit, is not covered.
- A node put back loses its speed for that substep and can sit inside the moved body or past a tether until later passes correct it. The existing body, tether and layer-order tests pass; no new test isolates these errors, and the motion has not been judged on screen.
- No release build, dressed rig or full frame was measured.
- No GPU run and no human playtest. Cloth panels need a local sidecar, and no shipped rig has one.
