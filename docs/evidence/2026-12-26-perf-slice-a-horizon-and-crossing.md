# Horizon and region crossings, 2026-12-26 JST

Code and tests at `882013e965534477f5cfcf64906300d8d0eae74e`, based on `be88d90c11d812576fbecb6cf4a1f5418fc76b0a`.

## What changed

- The horizon owns one ground entity per drawn neighbor. Water, cards and real trees use local coordinates under it. A crossing moves the ground, swaps surfaces at ring changes, updates card bounds and changes only the real trees that enter or leave reach. The 25-region window holds verified bundles, distant summaries and lazily built surface handles.
- A cold client stream hands the generated center to the enabled horizon. This avoids requesting it again from the prefetcher. Already dispatched jobs may still finish. Atlas can still generate independently on a cold miss. The public summary constructor checks each newly admitted bundle once, including inner tiles.
- The weather pool persists across crossings. Roof footprints and lamps follow the new region. The previous region's grass field handles and shared 64 KiB sky-view map stay available for an immediate return, keyed by seed and coordinates.

## CPU checks

Cargo used two build jobs, no compiler wrapper and zero debug info in the test and dev profiles.

| Command | Result |
| --- | --- |
| `cargo test -j 2 -p elnath_client --bin elnath_client horizon::` | 12 passed, 0 failed, 0 ignored, 870 filtered |
| `cargo test -j 2 -p elnath_client --bin elnath_client -- atmosphere:: garden:: svf_gi:: live::tests::a_warm_horizon live::tests::solo_border live::tests::stream_furnishes water::tests::the_plaza_pool --test-threads=2` | 43 passed, 0 failed, 0 ignored, 839 filtered |
| `cargo fmt --all -- --check` | 5 workspace packages, 0 differences |
| `cargo clippy -j 2 -p elnath_client --bins --tests -- -D warnings` | 0 warnings, 0 errors |
| `python -I -B tools/audit_privacy.py` | 0 findings, 522 tracked files at the code commit |
| `git diff --check` and `git diff --cached --check` | 0 whitespace errors |

The two test selections cover 55 distinct tests across horizon (12), atmosphere (24), garden (5), sky-view lighting (10), live crossings and scenery (3), and plaza water (1). A memory guard stopped an earlier attempt. The counts above come from completed runs.

On each leg of a settled east-and-back crossing, 18 of 24 visible neighbors kept their ground, water and card entity IDs. Six left, including the new center. The former center appeared immediately, giving 19 drawn neighbors on the crossing frame. The summary counter advanced by zero that frame and by five as the incoming column settled. Tests also checked terrain detail, tree heights and swaps, same-frame reversal and teardown.

Four changes between seeds at the same coordinates kept all 560 particle IDs, seeds and mesh handles. Returning reused the matching grass assets and sky-view allocation. The solo crossing regression compared journal entries, digests and save bytes across warm, disabled and absent horizon runs.

CPU only. No GPU capture, human playtest or frame-time measurement. Sustained 60 Hz remains unverified. Architecture map, feature catalog, systems list and backlog updates are deferred to the rollup.
