# Pass 182 #2–#3 · Case sorting gauge and case-lid tea mats

- Date: 2027-01-01 JST
- Tested commit: 3718ae3d95fe44522e59563c351a31ae24b09c33
- Base: main at e0b3c757936a196b7e47d1f42f47a0b319430bc9
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`

## Tea mats

`tea::table` puts a 150 × 150 × 4 mm board under each setting. Two boards and a 4 mm kerf make the fictional 304 × 150 mm lid. Both boards join the iron batch, which `tea::lay` already paints as timber.

| Part of one table | Triangles before → after | Vertices before → after | Batches before → after |
|---|---:|---:|---:|
| Iron, painted as timber | 332 → 356 | 996 → 1,068 | 1 → 1 |
| Plaster | 1,672 → 1,672 | 5,016 → 5,016 | 1 → 1 |
| Total | 2,004 → 2,028 | 6,012 → 6,084 | 2 → 2 |

`case_lid_mats_seat_both_settings_in_the_existing_batches` checks:

- Each board is one closed shell lying on the cloth. Every corner is within 334 mm of the table's axis, and the cloth reaches 345 mm.
- One end face per board is pale and faces the rim.
- The saucer foot meets the board to within 0.01 mm, with more than 6.9 mm of board on every side of it.
- The table's cups and saucers are the held models raised by 4 mm.
- A separating side leaves more than 10 mm between each board and both the teapot and the other board.

A temporary test, not committed, hashed every vertex attribute of `table()` with and without the change. It ran before the rebase, on `fe8091d0`, and was not repeated. #255 does not touch `tea.rs`.

| Vertices | Base | With mats |
|---|---|---|
| Iron stand, first 996 | `d64c2bb99f3f0bba` | `d64c2bb99f3f0bba` |
| Cloth and teapot, first 1,920 of plaster | `43c8a891e2c4832d` | `43c8a891e2c4832d` |

The rest of the plaster batch is the raised wares, so its hash changes as intended. `cup`, `saucer`, `unpack` and `serve` are untouched. Nothing was added to a per-frame system, the simulation or the journal.

## Sorting gauge

The design note asks for an offline inspection card with no shipped bytes. `case_gauge.rs` is declared under `#[cfg(test)]`, so it adds 0 triangles, 0 batches and 0 bytes to the game. It draws [the card](2027-01-01-pass182-case-sorting-gauge.svg) and [a control without the gauge](2027-01-01-pass182-case-sorting-control.svg) at 1 px/mm.

- Two 100 mm openings have 115 and 165 mm lintels. Passing both means short, the taller only means medium and neither means tall. Passing only the shorter is refused.
- All 24 comparisons (3 heights × 2 openings × 2 case errors of ±5 mm × 2 lintel errors of ±2 mm) grade correctly. The smallest gap is 18 mm.
- A tipped tall case is refused for its width before its height is read.
- The 90, 140 and 190 mm heights and the 90 × 70 mm footprint are found in meshes built by `Facade::build`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test -p elnath_client --bin elnath_client tea -- --test-threads=2` | 58 | 0 | 0 ignored |
| `cargo test -p elnath_client --bin elnath_client case_gauge -- --test-threads=2` | 4 | 0 | 0 ignored |
| `cargo test -p elnath_client --bin elnath_client carried_props -- --test-threads=2` | 13 | 0 | 0 ignored |
| `cargo fmt --check` | pass, exit 0 | | |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0, no lint overrides | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | | |
| `python -I -B -m unittest discover -s tools -p test_architecture_map.py` | 12 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*provenance*.py"` | 24 | 0 | 0 |

The `tea` filter ran alongside the other two. Their output ended with:

```text
test result: ok. 58 passed; 0 failed; 0 ignored; 0 measured; 1555 filtered out; finished in 174.82s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 1609 filtered out; finished in 1.45s
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 1600 filtered out; finished in 19.14s
```

## Callers checked

- `RegionPlugin` → `tea::register` → `tea::lay` → `table` → `mat`, with placement covered by the `live` tea table tests in the `tea` filter.
- `cup` and `saucer` are shared with `tea::unpack`. The `tea` and `carried_props` filters cover the held models.
- `case_gauge.rs` has no game caller.

## Limitations

- No GPU capture or human playtest. Whether the mats show a 3 px border and read as worn boards is unknown.
- No reader trial of either card, so the 10 of 12 readers in 5 seconds target is unmeasured.
- The design note's 32 paired replay and save traces were not run. The existing tea replay test passed.
- The full workspace suite was not run.
