# Wire C1: live gamepad, active glyphs, onboarding prompts and panel host

- Date: 2026-12-25 JST
- Tested commit: 24a6be1e1054c78d61414ffa0a08a03eb893db73
- Base: origin/main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows x86_64, CPU debug (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0`)

## Commands (at `24a6be1e1054c78d61414ffa0a08a03eb893db73`)

The client suite ran as two halves at the same time. The second skips exactly what the first selects, so together they are the whole suite: 766 tests, 760 passed, 0 failed, 6 ignored.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=4 secondary:: locomotion::` | 216 | 0 | 2 ignored: release benchmarks (548 filtered out) |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=4 --skip secondary:: --skip locomotion::` | 544 | 0 | 4 ignored: 1 release timing profile, 2 need Vulkan and the bundled VRM, 1 needs an audio output (218 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/live.rs crates/elnath_client/src/input.rs crates/elnath_client/src/glyphs.rs crates/elnath_client/src/scaffold.rs` | exit 1: 13 findings, all in `live.rs` | 0 new | 0 |

The hot-path lint also exits 1 on the base, with 14 findings in `live.rs`. This change adds none and removes one. `help.rs` and `live/panels.rs` have 0 findings.

## Tests added

| Test | What it proves |
|---|---|
| `live::tests::gamepad_and_keyboard_submit_identical_intents` | The same route on a keyboard and on a controller gives equal journals, digests, saves and replays |
| `live::tests::stick_drift_inside_deadzone_leaves_replay_unchanged` | Drift inside the deadzone changes neither the journal nor the glyphs |
| `live::tests::glyphs_follow_last_active_device` | Caps follow the device used last |
| `live::tests::scaffold_advances_only_on_accepted_actions` | Refused presses never advance a prompt, solo or connected, including a gift only the server refuses |
| `live::tests::scaffold_leaves_replay_unchanged` | Shown and dismissed prompts give equal journals and saves |
| `live::tests::queued_intent_reaches_solo_and_online_once` | A queued action runs once in solo and connected play; two equal ones both run |
| `live::tests::a_controller_never_leaves_a_key_stuck` | Held buttons do not leave a key pressed |
| `input::tests::raw_controller_events_reach_the_keyboard_through_the_input_plugin` | Synthetic raw controller events pass through Bevy's own `InputPlugin` |
| `help::tests::the_card_follows_the_controller_and_the_onboarding_prompt` | An open help card redraws its caps and prompt |

## Callers checked

- `RegionPlugin::build` registers `input::register`, `panels::register`, `QueuedIntent` and `OnboardingScaffold`. The solo and connected test clients both build through it.
- `input::read_pad` presses the keys that `live::sample`, practice (`J`, `N`, `H`), tea, the customizer and the help card already read. It runs inside `InputSystems`, before all of them. The wiring brief placed this in `live::sample`; it is in `input.rs` so practice and the open editor's guards see a controller in the same frame. `sample` reads only the stick.
- `Controls::intent` has two callers, solo `live::advance` and the connected sender in `online.rs`. The queued-action test covers both, and `online.rs` is unchanged.
- `OnboardingScaffold::record_action` is called by `live::advance` after an accepted submission and by `live::observe` from server snapshots.
- `help::spawn` keeps its signature for the crowded-HUD test in `hud.rs`, which passes.

## Performance Pass

- `read_pad` does fixed work per frame over 10 buttons and the connected controllers. It allocates nothing.
- Prompts and the queue are small `Copy` values. `observe` returns early once onboarding is complete; until then it clones the owner state on each changed snapshot.
- The help card is rebuilt only when it is open and the device or prompt changes.
- No timing was measured: `N/A`, no per-tick simulation or render work was added.

## Good Coding Practices Pass

- One simulation authority. Controllers, prompts and glyphs are not in the journal, saves or replay.
- No dependency, asset or locale key was added.
- The module-wide `dead_code` expectations on `input.rs`, `glyphs.rs` and `scaffold.rs` are gone. The remaining ones are on single items, each with a reason.
- A stale pack slot from a panel is refused by the simulation instead of panicking.

## Limitations

- **Playtesting with real gamepad hardware remains open.** Every controller here was synthetic. No person played it, and no GPU run, hidden or visible, was made.
- The onboarding prompt shows only on the F1 help card. The HUD was outside this slice.
- The right stick does not turn the camera, and a controller cannot move through the customizer rows.
- Heavy strike, shield and tea break have no default hotbar slot, and there is no rebinding panel. They work once bound.
- An open help card does not redraw when a hotbar binding changes.
- After a controller disconnects, its caps stay until a key or the mouse is used.
- Controllers are read while the window is out of focus.
- `QueuedIntent` is for one-shot actions. Held work such as gathering or crafting from a panel needs more wiring.
- The eight panel modules are empty.
- The first full suite run at the exact unfiltered command passed with the same counts, but before the last edit to `live.rs`. The halves above are the runs on the tested commit.
- The architecture map, feature catalog, systems list and backlog are not updated here. The rollup does that, so `generate_architecture_map.py --check` was not run.
- Independent blind review has not been done.
