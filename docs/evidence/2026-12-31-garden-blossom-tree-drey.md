# Leaf-woven squirrel dreys on scattered blossom trees

- Date: 2026-12-31 JST
- Tested commit: 4242d12abb8825524c3662e3157486a402d8a082 (rebased from 5a672e04958819f5eb9d0b2c56c00cd32b19971b onto main; `crates/elnath_client/src/garden.rs` bit-identical, only `docs/ARCHITECTURE_MAP.md` regenerated)
- Base: main at a182224b51675cbf0b4a37eb93ce1c11efd45d28
- Host: Windows 11, CPU only, debug. `CARGO_BUILD_JOBS=2`, `CARGO_INCREMENTAL=0`. No GPU run.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client garden:: -- --test-threads=2` | 25 | 0 | 0 ignored; 1498 filtered out by `garden::` |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |

## Measurements

Printed by the five drey tests with `--nocapture` on the tested commit. Clippy ran before the commit on the same `garden.rs`.

- Span, the largest distance between two added vertices: 0.329 m in mesh metres.
- Added triangles over the bare blossom boughs: 84 (limit 120), 12 of them in the three pale leaf ends.
- Worst unsigned distance to the support surface over 32 sway samples on the largest scattered blossom tree: 1.18 mm at the upper trunk, 1.16 mm at the bough (limit 2 mm). This is the roughly 1 mm embed depth at tree scale, in one rigid bough mesh, not an air gap.
- All 9 slivers enter the faceted oval. Deepest point of each of the 6 twigs under the facets: 9.1, 6.9, 4.5, 3.9, 9.7 and 3.4 mm. Both base corners of each of the 3 pale leaf ends are at least 3.8, 3.6 and 3.6 mm under the facets. Every sliver also reaches more than 5 mm outside the oval.
- Before the fix, on the geometry at 4cab4c9e5a110d1358c386d1760f3cef6a509894 with the new test added, the test failed: the second-deepest corner of the three leaf ends was 9.5, 13.6 and 6.5 mm outside the facets.
- Draw rate: 522 of 4397 scattered blossom trees over 256 seeds, 11.87%.

## Callers checked

- `scenery::spawn` → `garden::plant`: `dreys_are_planted_only_on_chosen_scattered_blossom_trees` calls `plant`. The drey boughs stand at exactly the chosen scattered blossom poses, also after the scatter zones are reversed. With those sites removed, the paint count is unchanged and there is one mesh fewer.
- `garden::tree_sites` (horizon and tea placement): now joins `scattered_trees` and `verge_trees` in the same order as before.
- `garden::tree` (horizon and impostor bake): builds no drey.

## Limitations

- No GPU run and no human playtest. The colors, the size on screen and how much the crown hides the drey are unreviewed.
- The span limit holds in mesh metres. The planted tree is scaled 0.94 to 1.33, so the drey is about 0.31 to 0.44 m in the world.
- The distant horizon tree does not show the drey.
- Only the `garden::` tests ran. The rest of the workspace tests are left to CI.
