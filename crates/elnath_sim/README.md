# Headless simulation

`Simulation::new(&bundle, actor_count)` verifies an `elnath_core::WorldBundle` and spawns its residents at their lots. Players start at the settlement centre. Coordinates are local millimetres, Y up, measured at the centre of each capsule. The supported region width is 2–1,000 metres. Spawn points need 320 mm of clearance from the region edge.

Call `step(&inputs)` once per 60 Hz tick (`TICKS_PER_SECOND`). Input order is stable actor slot order. Missing trailing actors idle. Send `RegionIntent::Move([0; 3])` to idle an earlier slot. Movement accepts up to 75 mm per tick (`MM_PER_TICK`, 4.5 m/s). Positive Y starts a jump from the ground. Gravity is 9.9 m/s² and continues without input. Vertical speed is kept in quarter millimetres per tick so it is exact. Residents walk 2.25 m/s; their strides alternate between 37 and 38 mm and cover exactly 2,250 mm each second. Rapier sweeps the capsules against terrain and the four walls. Characters can pass through one another and buildings. Capsule height rounds up to the millimetre so a walker never rests inside the controller's skin.

`Greet(id)` and `Help(id)` require the resident to be within two metres at the start of the frame. A bad action rejects the whole frame. Help supplies one unit of material. Each resident keeps their own record of helpers and greeters. These slots must remain assigned to the same players after restore.

`clock()` returns `WorldClock::at(region seed, tick)`: the day number, the second of the day, the time of day and the weather. A day lasts 240 seconds (14,400 ticks): Dawn 0–60, Morning 60–105, Midday 105–150, Dusk 150–190, Night 190–240. Weather is Clear, Breeze, Rain or Storm. It is rerolled every 30 seconds and moves at most one step. The clock is a pure function of seed and tick, so nothing about it needs saving.

Once per simulation second, residents score work, gathering, socializing, exploring and resting. Unmet needs (capped at 12), materials, memories, trade, both personality traits, motivation, friends, time of day and weather affect the scores. Dawn favours gathering, Morning and Midday favour work, Dusk favours the plaza and Night favours rest. Rain discourages outdoor goals. In a storm a resident picks an indoor goal, drops outdoor activity without credit and stays put once indoors, unless they are answering a player.

Each resident keeps the bundle's profile (`name`, `secondary_trait`, `history`, `daily_drive`, `home`, `workplace`) in `Resident::profile`. Work happens at the workplace lot, rest at the home lot, gathering 3 m from home, and socializing on a ring of eight points around the settlement plaza or beside a player who interacted with them. `whereabouts(slot)` reports Home, Workplace, Plaza or Outdoors. Gathering provides supplies for work.

Residents who stand at the plaza together are paired each second. A pair becomes friends after 10 seconds. Each resident holds up to 16 bonds and the newest 32 memories. A memory records the day, time of day, weather and one event: met a player, helped by a player, befriended a neighbour, sheltered from a storm or gathered at the plaza.

`save()` returns a local JSON checkpoint with a BLAKE3 digest. Pass the same bundle and those bytes to `Simulation::restore`. The checksum detects corruption. Only load trusted checkpoints. Checkpoints are schema 3, which counts 60 Hz ticks. Restore rejects other schemas, including the 30 Hz schema 2, a clock that does not match the tick, a profile or lot that differs from the bundle, and bonds or memories that name an unknown resident or a future day. The separate `Game` expedition adapter retains its local movement radius and route commands. Its content, journal and receipts still count 30 Hz ticks of up to 150 mm (`EXPEDITION_TICKS_PER_SECOND`, `EXPEDITION_MM_PER_TICK`), so existing saves replay to the same digests. It reconstructs the potter's routine and helper history from the version 1 journal. The flooded road shares the clock with seed 42; the `elnath` board prints day, time of day and weather, and `potter` prints the potter's current activity.

## Several regions

`Atlas::new(seed, actor_count, source)` joins regions of one seed into one world. `source` is any `Fn(RegionId) -> Result<WorldBundle, E>`, such as `elnath_worldgen::generate`. Every actor starts in region `[0, 0]`. Call `Atlas::step(&inputs)` once per 60 Hz tick with one intent per actor slot. A bad intent rejects the whole frame, as in `Simulation::step`.

An actor within 400 mm of a region edge who moves outward arrives 400 mm inside the neighbour, on its surface, with inventory, skills and task. `step` returns one `Crossing` per attempt. A refused crossing carries the reason and leaves the actor in place. `whereabouts(slot)` gives the region and local position, `world_position(slot)` one coordinate across regions.

Only regions with an actor in them step. An empty region keeps the tick it stopped at (`status`). When an actor returns it catches up in whole seconds: clock, weather and settlement events exactly, resident decisions once per second without walking. The result is deterministic but differs from 60 Hz stepping.

`Atlas::save()` returns JSON with a BLAKE3 digest: the seed, the tick, each actor and one delta per simulated region. It holds no terrain. `Atlas::restore(source, &bytes)` regenerates terrain from `source` and refuses a region whose bundle digest differs from the saved one. Only load trusted saves.

## CPU benchmark

```sh
cargo run --release -p elnath_sim --example bench_sim -- --actors 32 --npcs 64 --ticks 600
```

The example runs fixed ticks as fast as the CPU allows on a deterministic sloped test region. Timings include movement input generation and simulation. Setup, sorting and the final digest are outside the timed loop. Percentiles use nearest rank. Compare hashes across identical workloads on the same build.
