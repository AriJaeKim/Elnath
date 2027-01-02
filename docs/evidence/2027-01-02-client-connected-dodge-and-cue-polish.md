# Connected dodge refusals and combat cue fixes

- Date: 2027-01-02 JST
- Tested commit: aee238cc0bcfac0c86ac85a6564941b0a973b732
- Base: main at c6e7db7e68336926aea2bb01beadbb47d79c1bc3
- Host: Windows 11 Pro, debug build, no GPU run

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client online:: -- --test-threads=2` | 16 | 0 | 0 ignored, 1688 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client sound:: -- --test-threads=2` | 61 | 0 | 2 ignored, 1641 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2` | 271 | 0 | 5 ignored, 1428 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 182 | 0 | 1 ignored, 1521 filtered out by name |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check c6e7db7e68336926aea2bb01beadbb47d79c1bc3..HEAD` | pass, exit 0 | 0 | 0 |

`elnath_client` has no library target, so `cargo test --lib` cannot run for it. `--bin elnath_client` runs the same unit tests.

Clippy failed on 6a178a113cc6ef2ccf21f2380d22956ed72f66c9, the commit that changed the dodge check: `send` had dropped below the argument limit, which left its lint exception unused. The tested commit removes that exception, and every command above was run on it.

An earlier uncommitted draft failed two of the new tests because of their setup: the test jump was 1 mm high, and the solo player's own missed strike was still recovering. A later draft of the guard and flinch test failed because its setup never produced a flinch. In each case the tests were corrected and the client code was not.

## Callers checked

- Shift → `Controls::take_dodge` → `online::send` → `dodge_refusal`: a press that is sure to be refused sends no `Dodge`, `Move` goes on without a tick's pause, and the reason is shown. Checked against a server over the loopback link for low stamina (`a_refused_shift_leaves_the_connected_walk_alone`).
- `dodge_refusal` against `Atlas::check`, tick by tick, for real dodges, low stamina and a jump: what is held back is still refused when it would arrive, in the same words. Stagger and guard break use constructed views.
- A strike, guard or flinch on show never holds a dodge back, because the client is not sent how long it still lasts. `a_dodge_pressed_while_guarding_or_flinching_is_sent` runs the real simulation and checks that the server accepts such a dodge within the lead. `a_dodge_pressed_mid_strike_is_sent` covers strikes.
- Footing holds a dodge back only when the body stays in the air for the whole lead, with and without the walk (`a_dodge_pressed_before_walking_off_a_ledge_is_sent`).
- `online::receive`: a snapshot in which only `actions` changed is taken in. The existing test `receive_takes_in_an_action_that_changes_alone` already covered this, so no second one was added.
- `online::present`: a 1 mm rounding step does not turn the player at any tested frame rate.
- `encounter::blows` → `BlowKind::between`: startup to neutral or recovery with a new landed hit sounds one strike. A strike already heard as active is not repeated.
- `secondary::solo` → `Gait::combat_tick`: a real solo flinch gives the same pose weights as a stagger, peaks above 0.95 and fades below 0.001.

`elnath_sim`, `elnath_net`, the journal, saves and replay are unchanged.

## Limitations

- CI does not build, lint or test `elnath_client`; it skips the Rust client jobs. The client results above are local only.
- No GPU run, listening test or human playtest. The full workspace tests were not run locally.
- The client is not sent hitstop, strike recovery or how long a strike, guard or flinch still lasts. A dodge refused for those goes to the server and pauses the walk for a round trip.
- The check assumes a press takes 6 ticks to arrive. On a slower link a press can be held back that the server would have accepted on arrival. The player has to press again. The same can happen when a defeat or encounter reset clears a stagger, dodge or stamina cost while the press is on its way.
- Crafting does not hold a dodge back, because the server does not refuse one for it.
- The client now builds the region's collision a second time when it enters a region. That cost was not measured.
