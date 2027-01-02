# Strike and guard keys in connected play

- Date: 2027-01-02 JST
- Tested commit: bdf391c2962d548d24bb9364a68632ccea331198
- Base: main at c9853352da1cb3f5ef699f91c9988906d143e5b8
- Host: Windows 11 Pro, debug build, no GPU run

J, N and H already sent strikes and guard in connected play on main. The backlog and catalog still said they did not. This change shares the key reading and skill choice with solo play, lists the keys on the connected F1 card, and adds the missing test from a real key to the server and back.

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=2 --exact <names>`, nine runs that together name all 1,732 listed tests once | 1720 | 0 | 12 ignored: 9 timing profiles or benchmarks, 2 need Vulkan, 1 needs an audio output |
| `cargo test --locked -p elnath_client --test '*' -- --test-threads=2` | 3 | 0 | 15 ignored (`motion_qa` 8, `qa_suite` 3, `render_qa` 4) |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 653 | 1 error | `test_textures` cannot import Pillow, which is not installed here. CI leaves it out too |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/economy_audit.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

`cargo test -p elnath_client --lib` cannot run: the package has no library target. The `--bin` runs above replace it.

The client tests ran in nine parts because other work on the host pushed memory above 90%. Parts stopped by the memory limit were rerun whole, and the counts come from the complete runs only. No test failed in a stopped part.

An earlier full run on 20802ab13a1df6488f93f5fbc8895f30d4b75b39 failed `the_open_help_card_stays_clear_of_a_crowded_hud`, which expected 41 texts on the connected card. The new group adds a heading and two rows, so the test now expects 46. Its overlap and edge checks pass in both locales.

## Callers checked

- `live::sample` → `combat::online_input` → `practice::Input::read` and `skill` → `QueuedIntent` → `online::send` → `net::submit` → `ZoneServer`: real J, N and H presses against an in-process server, standing and walking. Each press gives one action in `Snapshot::actions`, a second press gives another, the aim matches the facing, the walk continues and the server rejects nothing.
- `combat::online_input` guards: no strike or guard is sent with the Focus panel (P) or the customizer (K) open, in photo mode (F10), or inside the village. The Plots, Civics and Forge panels use the same `InputOwner` check but were not pressed through in this test.
- `practice::sample` and `practice::fight`: the existing solo practice, journal, save and replay tests pass on the shared `Input`.
- `help::spawn_for`: solo lists the practice group, connected lists the combat group, and neither lists the other's.

`elnath_sim`, `elnath_net`, Protocol 15, the journal and save formats are unchanged.

## Performance and coding practices

- `Input` holds plain values, and choosing a skill makes one enum value. Neither allocates. This was read from the code, not measured.
- One key table, `HotbarAction::key`, serves solo play, connected play and the help card.

## Limitations

- No GPU run, hidden or visible, and no person played it.
- The keyboard test uses an in-process server on a cleared test atlas, not two machines over a network.
- CI does not build, lint or test `elnath_client`. The client results above are local only.
- `elnath_net` and `elnath_sim` tests were not run here. Their sources match main.
- The client does not predict strikes or guard. The pose and sound start when the server answers.
- Connected play has no stamina bar.
