# Wire C1: live gamepad, active glyphs, onboarding prompts and panel host

- Date: 2026-12-25 JST
- Tested commit: 0260346e6c6b1fcbba0fca64d4e5a725446379fd
- Base: origin/main at 05f00b057dc48e1b32fed93da99fa6cd00f29dd7
- Host: Windows x86_64, CPU debug (`RUSTC_WRAPPER=""`, `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0`)

## Commands (at `0260346e6c6b1fcbba0fca64d4e5a725446379fd`)

This commit fixes the last open blind-review finding. The four before it were fixed at `1f0548a977bac838f43b1c0cf206fb009a4ae34f`. Only the client modules named below were run on it, not the full client suite.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- input:: live:: online:: glyphs:: scaffold:: help --test-threads=4` | 81 | 0 | 0 ignored (692 filtered out) |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_client/src/live.rs crates/elnath_client/src/online.rs` | exit 1: 13 findings, all in `live.rs` | 0 new | 0 |

The hot-path lint gives the same 13 findings, on shifted lines, for these files at the reviewed head, `ac33c4743ac0e87f750b92b7a97724d0ab8f32f7`.

The full client suite last ran at `24a6be1e1054c78d61414ffa0a08a03eb893db73`, before these fixes: 766 tests, 760 passed, 0 failed, 6 ignored.

## Review fixes

| Finding | Fix | Test |
|---|---|---|
| P1: a key held on both devices went up when one let go | `input.rs` tracks the two holds apart. The key is down while either holds it | `a_key_stays_down_until_both_devices_let_go`, `unplugging_or_losing_focus_drops_only_that_devices_hold` |
| P1: a refused gift could advance a prompt after an accepted item use | A gift keeps its submission number and is settled in `online::receive`, before the next submission goes out | `connected_gift_credit_follows_its_own_submission` |
| P1: a refused gift could still be credited when an earlier item use became visible with the gift's acknowledgement, before the refusal | `Spending` keeps every unanswered submission that spends items and settles them oldest first. A missing item goes to the oldest one, never to a later gift | `a_delayed_gift_refusal_never_earns_credit`, `a_gift_waits_for_its_own_answer`, `no_order_of_late_answers_credits_a_refused_gift` |
| P2: `observe` cloned the owner state | It keeps a fixed-size `Copy` record | Existing prompt tests |
| P2: a replacement controller inherited a held trigger | Both triggers reset when the active controller changes | `a_replacement_controller_starts_with_its_own_triggers` |

The three input tests and the connected gift test fail when built against the client code at `93e7e1cb`. `a_delayed_gift_refusal_never_earns_credit` fails when added, with its `deliver` helper, to the client code at `ac33c474`: the refused gift is credited before its refusal arrives. The other two new gift tests use `Spending`, which does not exist there.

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
| `input::tests::a_key_stays_down_until_both_devices_let_go` | Both press orders and both release orders, with no extra press or release edge |
| `input::tests::unplugging_or_losing_focus_drops_only_that_devices_hold` | A disconnect leaves a typed key down, and lost keyboard focus leaves a controller's key down |
| `input::tests::a_replacement_controller_starts_with_its_own_triggers` | A second controller at 0.4 opens no hotbar bank after the first held one |
| `live::tests::connected_gift_credit_follows_its_own_submission` | An item use before or after a refused gift gives no credit. An accepted gift gives credit even if the next action is refused |
| `live::tests::a_delayed_gift_refusal_never_earns_credit` | Connected play with a real server and reordered snapshots. An earlier use's pack arrives with the gift's acknowledgement, ahead of its answer. A refused gift gets no credit, and an accepted gift gets it once its own pack arrives |
| `live::tests::a_gift_waits_for_its_own_answer` | An acknowledgement alone gives no credit, credit is given once, and submission numbers wrap |
| `live::tests::no_order_of_late_answers_credits_a_refused_gift` | Every run of four actions from seven kinds, with every choice of late answers, never credits more gifts than were accepted. With no late answers every accepted gift is credited |
| `help::tests::the_card_follows_the_controller_and_the_onboarding_prompt` | An open help card redraws its caps and prompt |

## Callers checked

- `RegionPlugin::build` registers `input::register`, `panels::register`, `QueuedIntent` and `OnboardingScaffold`. The solo and connected test clients both build through it.
- `input::read_pad` presses the keys that `live::sample`, practice (`J`, `N`, `H`), tea, the customizer and the help card already read. It runs inside `InputSystems`, before all of them. The wiring brief placed this in `live::sample`; it is in `input.rs` so practice and the open editor's guards see a controller in the same frame. `sample` reads only the stick.
- `Controls::intent` has two callers, solo `live::advance` and the connected sender in `online.rs`. The queued-action test covers both.
- `OnboardingScaffold::record_action` is called by `live::advance` after an accepted submission by `live::observe` from server snapshots, and by `online::receive` for gifts.
- `online::send` records each submission in `Spending`, which keeps only gifts, item uses, barters and purchases. `online::receive` is the only caller that settles them.
- `input::lift_pad` runs before Bevy's `keyboard_input_system` and takes the controller's keys out. `read_pad` puts them back after it, so every later reader sees both devices.
- `help::spawn` keeps its signature for the crowded-HUD test in `hud.rs`, which passes.

## Performance Pass

- `read_pad` does fixed work per frame over 10 buttons and the connected controllers. It allocates nothing.
- Prompts and the queue are small `Copy` values. `observe` returns early once onboarding is complete; until then it compares fixed-size values and clones no list. It scans the pack once per changed snapshot.
- `Spending` is a short list of unanswered submissions. It is checked once per accepted snapshot, returns at once when empty, and otherwise scans the two packs.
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
- The full client suite was not run on the tested commit.
- When late answers leave it unclear which submission failed, no credit is given, even if the gift was accepted. The prompt then waits for the next gift.
- The resident's thanks line in `online::receive` can still show on an acknowledgement that arrives before a refusal. It gives no onboarding credit.
- The architecture map, feature catalog, systems list and backlog are not updated here. The rollup does that, so `generate_architecture_map.py --check` was not run.
- The first four findings came from blind review of `93e7e1cb`, the last from blind review of `ac33c474`. The last fix has not been reviewed.
