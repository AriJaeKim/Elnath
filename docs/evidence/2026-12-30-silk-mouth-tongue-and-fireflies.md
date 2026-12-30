# Speaking-smile corners, tongue filtering, skin donor alignment and dusk fireflies

- Date: 2026-12-30 JST
- Tested commit: 3586ac3b9eb4ed7c19bc5567e77255ccb52adc32
- Base: main at c81bc65f67ce904775eea122769197b103c89c13
- Host: Windows 11, CPU, debug, `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`

Rebase note: All three source/shader files are byte-identical to tested commit `3586ac3b` (`silk::` 97/0, `atmosphere::` 46/0).
Only the index docs and regenerated `ARCHITECTURE_MAP.md` needed merging on `63cb0319`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client -- silk:: --test-threads=2` | 97 | 0 | 0 ignored, 1342 filtered out |
| `cargo test --locked -p elnath_client -- atmosphere:: --test-threads=2` | 46 | 0 | 0 ignored, 1393 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0, 15 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 1 inactive optional crate (`dyn-eq 0.1.4`) |
| `git diff --check origin/main` | pass (exit 0) | 0 | 0 |

An earlier run on the uncommitted tree had 140 tests pass and 3 fail: a test that read the particle palette before the first update, a test input large enough to overflow the flash sine, and `box_ramp` inside `portrait`, which an existing contract forbids. The two tests were corrected, and the tongue now widens its `smoothstep` edges by the pixel width. The existing contract is unchanged.

## Callers checked

- `silk.wesl` `fragment` → `portrait`: source snippets and CPU mirrors for the paint box, tongue fade and donor column. The donor column is judged against the shipped `face.png`.
- `atmosphere::ease` → `fade_flecks`, `animate`: ECS tests move one pool through Midday, Dusk, Night and Storm.
- The `eval_iris` test mirror now includes the vertical lid sweep of `lid_catch`. The `Silk` uniform stays 192 bytes.

## Limitations

- No GPU run and no human review. No test compiles `silk.wesl`, so the changed shader has not been compiled; the shader audit is a static check.
- The smile, tongue and firefly looks are unjudged. The tongue fade range and the firefly colour, size and timing are first values.
- Frame cost was not measured.
- The workspace test suite and the other crates were not run.
- Host RAM and CPU were read once before the first build (44% and 20%) and not monitored during it.
