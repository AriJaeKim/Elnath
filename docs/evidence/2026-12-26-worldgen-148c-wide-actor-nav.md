# Wide-actor navigation clearance

Slice 148-C, M3 B299, 2026-12-26 JST. Code and tests at
`a71bd7c35458761eef45277e405dccf53e531bf4` on base
`8a398853f44309799afb9c59da61819e1006fef1`.

## Calling the bake

Use `NavBake::bake_with_terrain_clearance` for wide actors. Above 450 mm
it emits schema 2. Wet and steep samples block a square margin of
`ceil(clearance_mm / spacing_mm)` steps, including diagonals. Both 650 mm
and 900 mm therefore reserve one ring on a 2,000 mm grid. The margin is
conservative and can close a narrow bridge. It stops at region borders.
It cannot account for unseen terrain across a seam.

The bake computes components, counts and the digest after classification.
Both `find_path` and `find_path_mm` use those cells. No resident or runtime
caller changed. At 450 mm and below this API returns the original schema 1
bake. Existing `bake_with_clearance` calls retain schema 1 at all radii
because the pinned route and synthetic grid checks also use 1,000 and
1,999 mm.

## Local CPU checks

`cargo test --locked -j 2 -p elnath_worldgen --lib --test nav --test nav_bake --test zero_drift`

| Target | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| Library | 23 | 0 | 0 |
| nav | 8 | 0 | 1 |
| nav_bake | 11 | 0 | 0 |
| zero_drift | 4 | 0 | 0 |
| Total | 46 | 0 | 1 |

Only the opt-in timing profile was ignored. The new tests check a bridge,
a shoreline detour, cliff thresholds on both sides, border clipping, fine
grid rounding and 50,700 sample classifications across four generated seeds
and three wide clearances.

All existing `zero_drift` hashes matched without editing the pins. Coverage
includes six individual seed triples, the 64-seed sweep, extreme coordinates
and 400 synthetic grids. The seed 42 standing navigation digest remains
`bf59c29f3b280b05cf81fddd6366590166ab3f7ca1659503a8bae77339feecee`.

- `cargo clippy --locked -j 2 -p elnath_worldgen --all-targets -- -D warnings` passed with zero warnings after correcting two test fixture lints.
- `cargo fmt --all -- --check` and `git diff --check` passed with zero differences and zero whitespace errors respectively.
- `python -I -B tools/audit_privacy.py` reported zero findings across 525 tracked paths before the evidence commit.
- `python -I -B tools/generate_architecture_map.py --check` reported a stale map (exit 1). The rollup owns regeneration and updates to the architecture map, feature catalog, systems list and backlog. This slice leaves all four untouched.
