# Headless simulation

`Simulation::new(&bundle, actor_count)` verifies an `elnath_core::WorldBundle` and spawns its residents at their lots. Players start at the settlement centre. Coordinates are local millimetres, Y up, measured at the centre of each capsule. The supported region width is 2–1,000 metres. Spawn points need 320 mm of clearance from the region edge.

Call `step(&inputs)` once per 30 Hz tick. Input order is stable actor slot order. Missing trailing actors idle. Send `RegionIntent::Move([0; 3])` to idle an earlier slot. Movement accepts up to 150 mm per tick. Positive Y starts a jump from the ground. Gravity continues without input. Rapier sweeps the capsules against terrain and the four walls. Characters can pass through one another and buildings.

`Greet(id)` and `Help(id)` require the resident to be within two metres at the start of the frame. A bad action rejects the whole frame. Help supplies one unit of material. Each resident keeps their own record of helpers and greeters. These slots must remain assigned to the same players after restore.

Once per simulation second, residents score work, gathering, socializing, exploring and resting. A day lasts 240 seconds. Unmet needs, materials, memories, trade, personality and motivation affect the scores. Residents head toward their chosen destination and spend time there to complete activities. Gathering provides supplies for work. Socializing takes residents to the plaza or a player who interacted with them.

`save()` returns a local JSON checkpoint with a BLAKE3 digest. Pass the same bundle and those bytes to `Simulation::restore`. The checksum detects corruption. Only load trusted checkpoints. The separate `Game` expedition adapter retains its local movement radius and route commands. It reconstructs the potter's routine and helper history from the version 1 journal.

## CPU benchmark

```sh
cargo run --release -p elnath_sim --example bench_sim -- --actors 32 --npcs 64 --ticks 300
```

The example runs fixed ticks as fast as the CPU allows on a deterministic sloped test region. Timings include movement input generation and simulation. Setup, sorting and the final digest are outside the timed loop. Percentiles use nearest rank. Compare hashes across identical workloads on the same build.
