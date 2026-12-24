# Ajian Motion stride curves in the procedural gait

- Date: 2026-12-25 JST for the runs below. The slice was briefed and named on 2026-12-24.
- Tested commit: `41b51012f2b007c475136d9ebcca42550e068f52`
- Base: `origin/main` at `436fc0ec` (#118)
- Host: Windows 11, Ryzen 7 7800X3D, 31.1 GB RAM, RTX 2080 Ti (driver 621.40), Vulkan, debug build. All GPU runs were hidden.
- Reference: [Ajian Motion](https://github.com/Ajian-Motion/ajian-motion) 6.3.0 at `3b2d144fe2d45f6fd3d1853253fb008e9810aca2`, MIT engine code. No character file, rig, clip or `Start.html` was copied. The notice is in [NOTICE](../../NOTICE).

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client -j 2 --no-fail-fast -- --test-threads=2` | 465 | 0 | 15: 14 need Vulkan, one needs an audio output |
| Hidden Vulkan: `--test qa_suite -- --ignored --test-threads=1` | 3 | 0 | 0 |
| Hidden Vulkan: `--test motion_qa -- --ignored --test-threads=1` | 5 | 0 | 3: the host RAM guard stopped the run at 90.6% during the sixth test |
| Hidden Vulkan: those three `motion_qa` tests, one process each | 3 | 0 | 0 |
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo clippy --locked -p elnath_client --all-targets -j 2 -- -D warnings` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0: 884 crates, 42 assets, 0 errors | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

All eight `motion_qa` tests passed on the tested commit, but never in one uninterrupted run. An earlier whole run also stopped, at 93.4%, during a different test. The processes behind those two spikes were not recorded. In the logged rerun the client held at most 1.5 GB and total RAM peaked at 60.3%, with other sessions' `rustc` and `link` as the largest processes.

### Regression found and fixed

At `8a717503`, `hidden_stock_keeps_the_aster_override` failed. The left arm changed by 15.75 rad/s in one frame when movement stopped, over the limit of 12. The legs brake in about two ticks and the new arm curves followed them. The CPU stop tests only checked legs. The trunk and arms now follow their own speed (`poise`, 10 rad/s). `starts_stops_and_releases_never_snap_the_arms_or_trunk` covers it on both rigs and fails at 20 rad/s.

## Foot slide

Mean mm of slide per metre travelled at 4.5 m/s, on flat ground, over 48 stride phases. "Generic" is the test rig that the earlier figures used. Worst is the worst phase.

| Case | Main, mean | Port, mean | Main, worst | Port, worst |
|---|---|---|---|---|
| Steady run, generic | 75.4 | 16.4 | 83.1 | 24.4 |
| Steady run, Yura | 78.0 | 25.6 | unknown | unknown |
| Start from rest | 149.1 | 109.9 | 149.1 | 109.9 |
| Start from zero speed at any phase | 209.4 | 144.8 | 315.8 | 220.6 |
| Stop | 156.8 | 81.0 | 244.6 | 121.5 |
| Key released for 1 tick | 86.3 | 34.9 | 97.0 | 41.6 |
| 3 ticks | 115.1 | 65.6 | 144.3 | 95.2 |
| 5 ticks | 146.9 | 85.0 | 199.0 | 111.7 |
| 8 ticks | 185.2 | 108.4 | 262.9 | 153.7 |

On 25% grades the port's steady run slides 21.1 uphill and 22.5 downhill (main 75.4), and Yura's 24.4 and 33.8. Yura slides 116.0 in a start from rest and 93.7 in a stop. A sole that lies flat slides 0.00 mm in a steady cycle. The rest is counted while the heel lands and the toe leaves.

Main's gait fails three of these gates on Yura's proportions: steady slide 78.0 against 76, a small hop 13.04 rad/s against 13, and an uphill walk landing 17.09 mm against 17. Those gates had only run on the generic rig.

## Continuity

Highest joint speed / largest change per frame, in rad/s. CPU rows are flat ground on the generic rig, except the arm, elbow and trunk rows, where the port column is the worse of the generic rig and Yura.

| Case | Main | Port | Limit on the change |
|---|---|---|---|
| Walk, shin | 8.1 / 4.7 | 8.3 / 5.3 | 8 |
| Run, shin | 15.2 / 11.2 | 16.6 / 12.8 | 16 |
| Run, foot | 12.0 / 6.8 | 13.5 / 8.3 | 16 |
| Run, upper body | 8.8 / 1.9 | 7.9 / 1.9 | 3 |
| Start at any phase, leg | 20.8 / 13.6 | 20.8 / 15.7 | 20 |
| Start at any phase, leg, 25% downhill | 25.5 / 16.8 | 25.5 / 16.8 | 20 |
| Run landing, leg | 15.3 / 11.5 | 16.7 / 12.9 | 13 |
| Run landing, arm | 11.9 / 6.0 | 11.0 / 5.4 | |
| Run takeoff, leg | 11.7 / 7.3 | 12.2 / 7.7 | |
| Stop, arm | 8.9 / 4.6 | 9.5 / 7.2 | 12 |
| Stop, elbow | 13.9 / 6.2 | 15.3 / 6.8 | 12 |
| Key released for 5 ticks, arm | 8.9 / 4.6 | 9.6 / 9.9 | 12 |
| Key released for 1 tick, trunk | 11.2 / 16.6 | 11.9 / 16.8 | 17 |

The run is slightly quicker in the shins and feet than before. Stops and releases are quicker in the arms. All stay inside the limits.

GPU motion QA, largest change per frame. The session limits are 12 in the body and 20 in the legs. No loop reports an error.

| Avatar | Walk, legs | Run, legs | Session, body | Session, legs |
|---|---|---|---|---|
| Aster, main | unknown | unknown | 8.4 | 11.3 |
| Aster, port | 5.2 | 12.3 | 8.4 | 12.6 |
| Yura, main | unknown | unknown | 8.4 | 13.2 |
| Yura, port | 4.0 | 11.1 | 8.4 | 11.5 |

## Coordination

| Measure, Aster / Yura | Walk | Jog, 3 m/s | Run | Sprint |
|---|---|---|---|---|
| Arm against its own leg, correlation | -0.94 / -0.94 | -0.98 / -0.98 | -0.95 / -0.95 | -0.83 / -0.82 |
| Arm with the other leg, correlation | 0.96 / 0.96 | 0.99 / 0.99 | 0.94 / 0.93 | 0.81 / 0.80 |
| Pelvis shift over each foot, mm | 20.9 / 19.0 | 16.6 / 14.9 | 11.9 / 9.9 | 12.0 / 10.9 |
| Pelvis between steps against mid-stance, mm | -25.5 / -15.9 | -29.7 / -24.2 | +17.1 / +20.4 | +16.2 / +19.4 |

`a_coordinated_run_leaves_the_digest_unchanged` compares the simulation digest with and without the pose. No file in `elnath_core`, `elnath_sim`, `elnath_worldgen` or `elnath_net` changed.

## Performance pass

CPU time of the `pose` system for one avatar, client crate at `opt-level = 3`, 20,000 calls, three runs of each build in turn. The benchmark was temporary and is not in the repository. Ranges are over the three runs.

| Case | Main p50 / p95, µs | Port p50 / p95, µs |
|---|---|---|
| Stand | 6.9–7.0 / 7.7–7.8 | 8.1–8.2 / 9.2–11.9 |
| Walk | 7.6–7.7 / 8.5–9.5 | 9.0 / 10.4–11.5 |
| Sprint | 7.5–7.7 / 8.6–9.4 | 10.0–10.1 / 11.2–14.2 |

`pose` costs more on this branch, by about 1.3 µs standing or walking and 2.5 µs sprinting. The added code does not allocate on the heap, by reading; no allocation counter was run. GPU p50 and p95: N/A, no draw call, mesh or shader changed. Replay parity: the digest test above and the replay checks in `qa_suite` and `motion_qa` pass.

## Good coding practices pass

- The curves in `ajian_gait.rs` are pure functions with named constants, and eight unit tests cover them. `locomotion.rs` keeps the state and the leg solver.
- No dependency was added. Existing gait gates were kept, and Yura's proportions now run through them.
- Domain tool: Ajian Motion is the locked reference for locomotion in the [tool ruleset](../TOOL_RULESET.md). The ruleset row now lists the stride curves as current and the balance and full-body gestures as planned.
- Independent blind review: not done.

## Callers checked

- `Gait::advance` → `locomotion::pose` through `secondary::solo`: the CPU gait tests, `qa_suite` and `motion_qa` on Yura and Aster.
- The same through `replicated`: existing CPU client tests only. No connected GPU run.
- `Skeleton::gait_cycle`, used by motion QA for the walk and run loops: `motion_qa`.

## Limitations

- Nobody has played it. An agent looked at two moving stills of each avatar. Footstep audio was not listened to.
- `render_qa` was not run. The paired cloth and tissue captures were not repeated.
- Soles are stiff. Yura's toe bones do not bend.
- A 3 m/s jog still vaults by about 3 cm like a walk.
- The running pelvis is lower than before, about 15 cm under its bind height in a sprint.
- The arm swing stops at 35 degrees, against 49.56 in the reference.
- Releasing the key for one tick at a run jolts the trunk by 16.8 rad/s in one frame. Main does the same at 16.6. It is in the backlog.
- Turns, uneven terrain and connected play were not measured. Shoe burial was not measured on slopes.
