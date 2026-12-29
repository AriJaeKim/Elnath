# Post-stagger immunity is spent only on ticks free to act

- Date: 2026-12-29 JST
- Tested commit: d76f5fc137e4a8e3d6e3e5b434cb28f470d6e12d
- Base: origin/main at 12ac981459481b65319095be66012167e9332379
- Host: Windows 11 x86_64 CPU workstation, debug profile, no GPU run

## Change

The countdown was not stuck: `combat::resolve_combat_tick_into` already lowers `post_stagger_immunity_ticks` once per resolved tick and `melee::resolve` writes it back. It also lowered it on ticks that should not count:

- while the fighter or spirit was held by hitstop, and
- during a fighter's stagger while a dodge was still running, because the resolver is then shown the dodge instead of `Staggered`.

`melee::resolve` now keeps the previous value on those ticks. No field, save format or resolver rule changed, and no allocation was added.

## Commands

Run with `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=` and `RUST_TEST_THREADS=1`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | none |
| `cargo test --locked -p elnath_sim -p elnath_net -- --test-threads=1` | 853 (68 result lines) | 0 | 33 marked `ignored` |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | none |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | none |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | none |

Fmt and clippy ran on the same source before a tool server restart cut off the first test run. The test run above is the complete rerun.

The three new tests in `simulation::melee::tests` were also run with the two guards removed, before the commit: 0 passed, 3 failed. With the guards, 3 passed.

## Callers checked

- `Simulation` step (`simulation/step.rs`) is the only caller of `melee::resolve`. The new tests drive it through `Simulation::step`, for a fighter struck by a Training Spirit, a spirit struck by a fighter, and a stagger overlapping a dodge.
- `simulation/views.rs` calls `melee::view`, which is unchanged and does not expose the immunity count.
- `Fighter::valid` and `TrainingSpirit::valid` bounds are unchanged; the kept value never exceeds `POST_STAGGER_IMMUNITY_TICKS`.

## Limitations

- This changes simulation results. A recording or save made before it, in which hitstop or a dodge overlapped the window, can replay differently after it. The existing tests pass, but no old combat recording was replayed for this case.
- The dodge-overlap test sets the stagger directly on a dodging fighter rather than landing the blow that causes it.
- The new tests set combat state directly to land blows on chosen ticks.
- No client run and no human playtest. `elnath_client` was not built.
- The feature catalog and other shared prose docs were left unchanged, as this slice's file scope requires.
