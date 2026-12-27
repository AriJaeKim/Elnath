# Visible carried props and hand attachment

2026-12-27 JST. CPU-only client checks on code commit `985d4cec4b9c18e2cf906d411630c90a1e2344e2`.

Gather displays a tied bundle across both palms. Forge displays a hammer in the right hand. Both use the existing owner cues and hand timing. The two-bone arm solve runs before tea takes control. The props follow the propagated wrists before visibility propagation. No simulation, save format or wire changes.

## Checks

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- carried_props hand_pose tea connected --test-threads=1` | 65 passed, 0 failed, 0 ignored, 918 filtered out |
| `cargo clippy --locked -j 2 -p elnath_client --all-targets -- -D warnings` | Passed with 0 warnings |
| `cargo fmt --all -- --check` | 0 differences |
| `git diff --check` against the slice base | 0 errors |

The added-line privacy scan found 0 local user paths, machine names or personal identifiers.

## What the CPU checks cover

- Both sockets stayed within 0.1 mm of independently calculated positions in 54 combinations of side, scale (0.75, 1.0, 1.5), parent rotation and wrist flexion with authored roll. A right-only rig kept the hammer. Missing wrists hid both props.
- Both palms supported the bundle and clip restoration recovered the sampled upper arms and elbows. The hand take held at frame 131 of 263 during walking, released after the 8-second limit and faded over frames 185–217. Strikes and greetings suppressed contact.
- The real tea input and visibility systems showed 0 overlapping frames across both prop kinds, including zero-duration frames.
- The test-thread allocator counted 0 allocations across 10,000 warmed calls to clip restoration, pose with bundle IK and attachment. The same 2 unparented entities, 2 meshes and 1 shared material survived 1,000 alternating pickup and release cycles.
- Solo gather and craft produced identical simulation digests, simulation saves and atlas save bytes with and without the presentation systems. The connected fixture injected owner changes through the in-process client's receive path. Duplicate updates, rejected work and orders caused no pickup.

## Deferred

GPU capture and human inspection of grip clearance, arm motion and release on the public rigs and external avatars remain open. The integration rollup owns the architecture map, feature catalog, systems list and backlog updates.
