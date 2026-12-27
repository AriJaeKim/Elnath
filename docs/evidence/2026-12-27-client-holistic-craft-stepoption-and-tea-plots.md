# Desktop workshop choices and tea plot previews

- Date: 2026-12-28 JST (2026-12-27 slice)
- Tested commit: 4a4fdbe7a217fc52f0eced4f6adb8d9982899299
- Base: origin/main at f5a696f6e2537770e0a302d1ed28c47be7b6c7d3
- Host: Windows 11 Home, Intel Core i7-11370H, unoptimized dev and test profiles

## Commands

Cargo used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `RUST_TEST_THREADS=1` and a worktree-local `target/warm` cache. Only third-party dependencies were copied into the cache. The host passed the memory, CPU and free-space checks before each reported Cargo command.

| Command | Passed | Failed | Ignored / skipped |
|---|---:|---:|---:|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client craft` | 18 | 0 | 0 |
| `cargo test -p elnath_client plots` | 8 | 0 | 0 |
| `cargo test -p elnath_client panels` | 50 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0, 60 assets, 898 crates) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |
| `git diff --check f5a696f6e2537770e0a302d1ed28c47be7b6c7d3 HEAD` | pass (exit 0) | 0 | 0 |

The filters overlap. The main binary filtered out 1,051, 1,061 and 1,019 tests respectively. Each command also filtered out 18 integration tests (11, 3 and 4). The initial cold Clippy build was stopped during dependency compilation and restarted with the third-party cache. Only completed runs on the tested commit are counted.

## Phase-dependent workshop options

The panel filters the menu and rechecks the selected option on press, click and refresh against the latest owner view. The simulation exposes the same view conversion for live crafters and test sessions. The solver's existing quench and cooling thresholds are shared unchanged. No Fluent strings, assets, wire fields or replay rules changed.

- `craft_choices_execute_the_advertised_solver_phase` feeds real `CraftSession` views into the panel and applies its queued steps to those sessions. A fresh blade skips both special Temper actions. A heated blade starts water quenching. At exactly 650 °C the view allows a quench and excludes reheating. During cooling, crossing below that threshold invalidates a held quench click before refresh.
- After cooling, the targeted reheat increases temperature by 60 °C with martensite present and quenching off. In the temper band a final targeted pulse stops at 255 °C. The replicated quench tag alone cannot distinguish active cooling from hardened steel. Outside the temper window the panel only offers reheating when that tag persists at or below the quench finish temperature.
- An uncentred pot skips firing. Four ordinary Work clicks shape the clay without changing temperature. Six targeted Work clicks after centring set the firing flag and reach 1240 °C.

## Callers checked

- The desktop craft panel cycles options on a primary click. Only the matching step queues a `RegionIntent::CraftAction`. Tests inspect water, emulsion oil and air quenching, oxidizing, neutral and reducing kilns, and 840, 255, 1240, 85 and 78 °C targets. The queue retains `StepOption::None` on unrelated steps and after wrapping or changing sessions. A held step is cancelled when the choice changes.
- An oxidizing pot made from two 50-purity inputs was shaped, refined, heated and held for 140 ticks. The panel rendered the current `CraftSession::previews` values through an owner snapshot. `CraftSession::finish` confirmed a score of 77 and a stamped item quality of 72. The panel uses `quality(quantized_skill_level(score))` and displays purity separately.
- The tea panel checks squared XZ distance against the inclusive 2,500 mm radius. Only the label rounds to metres. Ten exact spawn offsets matched `Simulation::check` for planting on a free site, including (2500, 0), (2500, 1) and (1500, 2000) mm. A sweep of 5,001 X values with four Z probes each checked the boundary and the next millimetre with an independent Y offset. All 20,004 comparisons agreed, with zero false positives.
- The selected crop uses copies of `TeaPlot` to compare picking now, no cloth and 80% cloth. Four cultivars, seven half/heavy shade histories and three starting densities gave 84 states and 252 comparisons with actual harvest. Online refresh also covered a removed cloth with a retained heavy-shade streak, an unripe crop and a missing slot.

## Performance and coding practices

- Over 60 frames the previous solo site-list fetch allocated 60 times. The warmed solo panel with cached site geometry and alternating shade previews allocated zero times. The warmed online panel also allocated zero times. Opening the panel, loading a region or rebuilding changed plot rows can still allocate.
- Before and after phase filtering, the craft refresh recorded zero allocations over 60 unchanged frames, 60 option changes and an active/idle/active transition. Both locales passed CPU layout checks. The changes reuse the existing Bevy controls, simulation radius helper, craft stamp conversion and agronomy methods. The simulation view now checks option availability. No dependency, solver behavior, journal, Protocol 13 or Schema 1 changes were made.

## Limitations

The score and stamped quality apply to the sampled state. Protocol 13 omits internal kiln blister ticks, so the panel cannot predict a later finish. It also omits plot coordinates, so online reach remains unknown. Shade comparisons are for immediate picking without advancing the day. No hidden GPU run, GPU timing, visual inspection or human playtest was performed. GPU verification, the four project index updates including architecture map regeneration and checking, and independent blind review are deferred to rollup.
