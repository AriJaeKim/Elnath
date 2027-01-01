# Dodge and combat poses in connected play

- Date: 2027-01-02 JST
- Tested commit: 0876f4204323549c800b58e1bc9cbb66e709fb94
- Base: main at e0e20a6eb7735b83ea53d0944d2c07a795397de0
- Host: Windows 11 Pro, debug build, no GPU run

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client online:: -- --test-threads=2` | 10 | 0 | 0 ignored, 1675 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client locomotion:: -- --test-threads=2` | 158 | 0 | 0 ignored, 1527 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client live:: -- --test-threads=2` | 182 | 0 | 1 ignored (`profile_frames`, a release timing profile), 1502 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client help -- --test-threads=2` | 18 | 0 | 0 ignored, 1667 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client hud:: -- --test-threads=2` | 32 | 0 | 0 ignored, 1653 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client secondary:: -- --test-threads=2 --skip secondary::cloth` | 180 | 0 | 2 ignored, 1503 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client secondary::cloth -- --test-threads=2` | 90 | 0 | 3 ignored, 1592 filtered out by name |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check e0e20a6eb7735b83ea53d0944d2c07a795397de0..HEAD` | pass, exit 0 | 0 | 0 |

An earlier draft failed `connected_shift_dodges_once_a_press_and_poses_it_without_a_bar`. The fading position correction after a dodge turned the player's body along 1 mm steps, so the next dodge went the wrong way. `online::present` now turns the player only above 0.5 m/s.

## Callers checked

- `live::sample` → `Controls::take_dodge` → `online::send`: real key input against an in-process server. One dodge per press, twice in the same direction, and along the walk.
- `online::Snapshot::read` and `receive`: two real clients on one in-process server each see both players' actions while one dodges. A change to one action alone, the player's own or another's, updates the snapshot.
- `secondary::replicated` → `Gait` → `locomotion::pose`: startup, active, recovery, guard, dodge, flinch, guard break and stagger for both players, on rigs without a chest bone. Every rotation checked stays finite. After `Neutral` both rigs match a pair that never fought. No heap allocation after warm-up.
- `secondary::solo`: flinch now feeds the same recoil as stagger.
- `help::spawn_for`: the dodge key is listed in solo and connected play.

`elnath_sim`, `elnath_net`, the journal, saves and replay are unchanged.

## Limitations

- No GPU run, hidden or visible, and no person played it.
- CI does not build, lint or test `elnath_client`; it skips the Rust client jobs. The client results above are local only.
- The full workspace tests were not run locally.
- Connected play has no strike or guard key. Strike, guard, flinch, guard break and stagger poses are tested with constructed actions, not a fight through a server.
- The client does not predict the dodge. The body moves when the server answers.
- `ActorAction` has no direction. Another player's dash follows the way their body faces, and their guard faces ahead.
- A dodge already under way when a player is first seen shows no dash.
- No stamina bar and no strike, guard or dodge sound in connected play.
- The solo flinch recoil has no test of its own.
