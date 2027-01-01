# Client lookdev and atmosphere precision

2027-01-01 JST. Implementation `6c3e657b8cd50241ad2c302929a61a17ab7ae028` on `76bc851f68a8f8e459b74de957dec12b2ee412e8`.

## Presentation boundary

- Silk attenuates directional sheen as projected up approaches zero. The pole test sweeps 2,412 samples across both poles, two axes and three tilts. In both lantern walks, dark and out-of-range lamps skip normalization and shading. World links the predicate from gleam, silk supplies the equivalent predicate in its own module.
- The idle soak path returns before collecting asset IDs. An untracked sentinel tests that the scan is skipped. New hair still picks up steady rain. No allocator profiler ran.
- Room glass rejects nonpositive exits before interior and reflection work. The room material disables standard fog and uses the same mist source, eased shade, style and haze tint as terrain. Tests cover 12 weather/style combinations and seven distances. Bevy parsed both combined WESL sources. No GPU compilation, timing, capture or human playtest ran.
- The 128 m rain mask uses 2048 by 2048 R16Uint texels (8 MiB, previously 0.5 MiB). One 0.0625 m cell of padding keeps all four taps covered under the roof. Bilinear exposure reaches full rain within 0.125 m perpendicular to each isolated eave. The CPU test samples both sides in 1 mm steps across four edges each on a cottage and forge. This bound applies along the edge normal, not radial distance from a corner.
- No simulation, journal, input, network or save files changed. All six pinned 30-second simulation digests matched. The client journal comparison across presentation clocks passed.

## Local checks

Cargo used `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0` for Clippy and binary tests. A host CPU sample during the test build reached 99%, above the 95% guard. Monitoring paused for a recheck at 80%. The build continued. No RAM sample exceeded 90%.

```text
cargo fmt --check
(exit 0, no output)

cargo clippy -p elnath_client --all-targets -- -D warnings
    Finished `dev` profile [unoptimized] target(s) in 8m 09s

cargo test -p elnath_client --lib -- --test-threads=2
error: no library targets found in package `elnath_client`

cargo test -p elnath_client --bin elnath_client -- --test-threads=2
running 1580 tests
test result: ok. 1569 passed; 0 failed; 11 ignored; 0 measured; 0 filtered out; finished in 1322.46s

cargo test -p elnath_sim --test sim_perf half_a_minute_keeps_its_digests -- --test-threads=2
test half_a_minute_keeps_its_digests ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out; finished in 32.74s

python -I -B tools/generate_architecture_map.py
python -I -B tools/generate_architecture_map.py --check
(exit 0, docs/ARCHITECTURE_MAP.md is current)

python -I -B tools/audit_shaders.py --strict
SUMMARY status=pass shaders=15 loc=4492 bindings=25 textureSample*=18 guards=26 errors=0 warnings=0

python -I -B -m unittest discover -s tools -p test_audit_shaders.py
Ran 33 tests in 0.989s

OK
```

Client log SHA-256 `0ebc4284d117e41d361f6434fffcb444000c695da98f0faba0056ff0684ca2a1`. The requested library command cannot run on this binary-only package. The full binary suite above covers its tests.

## R1 follow-up

Implementation `b798f5d8661989d749105d380e60516d147affc6`, 2027-01-01 JST.

- `main` passes the glazing from `atmosphere::spawn` to `scenery::spawn`. Both facade LODs bind the same forward `RoomMaterial` with standard fog off. Only near glass carries the interior tag. The far mesh has no second UV set, so it skips the interior and applies the same world veil to lit paper. Lanterns still bind `Pane`.
- `both_facade_lods_share_room_mist_but_only_near_glass_has_a_tag` checks the spawned meshes and the headless paper fallback. `room_uses_world_mist_across_weather_and_style_changes` compares the glass uniform against masonry updated by `horizon::match_sky` for 12 weather/style pairs at seven original distances and 17 points from 30 through 34 m. `removing_endfield_restores_hybrid_glass_in_steady_weather` covers resource removal.
- `masonry::soak` binds the mask by handle. Only shader texture loads need the pixels after upload. `a_region_swap_replaces_the_rain_mask_once` checks the pre-extraction bytes and render-only usage. The 8 MiB CPU pixel buffer is transient. No GPU memory profiling, GPU capture or human playtest ran.

Cargo used two jobs, debug info off and incremental compilation off. The monitor suspended the job at 95.6% CPU and 62.7% RAM and resumed after load fell.

```text
cargo fmt --check
PASS
cargo clippy -p elnath_client --all-targets -- -D warnings
PASS (3m 43s)
cargo test -p elnath_client --bin elnath_client -- --test-threads=2
test result: ok. 1570 passed; 0 failed; 11 ignored; 0 measured; 0 filtered out; finished in 1339.38s
python -I -B tools/generate_architecture_map.py --check
PASS
python -I -B tools/audit_shaders.py --strict
SUMMARY status=pass shaders=15 loc=4492 bindings=25 textureSample*=18 guards=26 errors=0 warnings=0
```

Client log SHA-256 `23af9ef215916a222b78b856261ccaea39501b8479fb7b5d2a034bf234cf3188`.
Clippy log SHA-256 `fc09dcbbaf7dd9d8d321034ee15fe5c374806d58651e2646a734553516c50aaa`.
