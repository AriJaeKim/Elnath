# Forge damage and save bounds, 2027-01-01 JST

Code commit `eeb11d9008170d2a9fd44784e97ea0baaab53aa8` on `f559026dd26511d89a411ebe03fe092496bee288`. Windows, `CARGO_BUILD_JOBS=2`.

## Verification

| Command | Result |
| --- | --- |
| `cargo fmt --check` | Exit 0, no output |
| `cargo clippy --workspace --exclude elnath_client --all-targets -- -D warnings` | Exit 0, Finished `dev` profile [unoptimized + debuginfo] target(s) in 10.99s |
| `cargo test --workspace --exclude elnath_client -- --test-threads=2` | Exit 0, 1150 passed, 0 failed, 39 ignored, 0 measured, 0 filtered across 82 result lines |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 0, `docs/ARCHITECTURE_MAP.md is current` (checkout prefix omitted) |
| `python -I -B tools/audit_save_compat.py --check-repo` | Pass, protocol 14, atlas 1, checkpoint 5, session 1 |
| `git diff --check f559026dd26511d89a411ebe03fe092496bee288..HEAD` | Exit 0 |

The first compile caught a non-const conversion, fixed before commit. An earlier run on changing sources was stopped after a 97% CPU sample. The completed run below preceded a punctuation correction in BACKLOG.md. All code and test files are identical to the cited commit. Raw combined test log SHA-256 `4f728c225988e75d544d28ec99e27f0c28810627f82b682378226626afac9b53`.

## Coverage and limits

- `compile_skill` includes catalyst damage in base damage. The shortest combo leaves at most `floor(38 * ticks / 60) - base` trigger damage. Base, stamina efficiency and serialized swing fields stay unchanged. The compiler check covers 12,096 combinations including rejected recipes. This does not enable trigger effects in combat.
- `load_atlas`, zone load and offline import check file length and limit reads to 64 MiB plus one byte. File errors use `InvalidData`. In-memory restores retain their static string errors. The same limit applies to encoded snapshots before publication. Total heap usage and in-progress serialization can exceed that limit. Larger worlds require a future storage change.
- `Terrain::new` rejects invalid sample counts, spacing and extents before Rapier. Region inputs are integers. NaN and infinity cannot be represented.
- Failure injection covers partial writes and replacement boundaries. A torn journal is rejected intact. There was no physical power-loss test. Terminal and Journal handoffs and solo/server round trips exercise the shared save paths headlessly. The desktop client, GPU, ignored tests and online crossing changes are outside this run.

## Selected test output

```text
test skill_forge::tests::exhaustive_all_12096_combinations_satisfy_every_cap_and_invariant ... ok
test skill_forge::tests::triggered_damage_respects_exact_chain_budget ... ok
test persistence::seat_numbers::tests::numbers_follow_the_atlas_that_a_crash_leaves_behind ... ok
test persistence::tests::oversized_atlas_is_never_treated_as_missing_or_replaced ... ok
test persistence::tests::partial_write_rolls_back_but_failed_directory_sync_has_committed ... ok
test one_seat_solo_server_solo_preserves_digest ... ok
test atlas::tests::canonical_save_matches_the_typed_tuple_even_after_pretty_printed_input ... ok
test atlas::tests::save_limit_precedes_json_and_world_generation ... ok
test journal::tests::interrupted_row_write_restores_the_synced_prefix ... ok
test terrain::tests::invalid_grids_are_rejected_before_rapier ... ok
test full_journal_keeps_the_committed_turn_and_digest ... ok
test replay_fails_closed_on_modified_or_torn_records ... ok
test terminal_and_journal_resume_each_others_commits ... ok
test failed_replacement_preserves_previous_recording_and_foreign_temp ... ok
test malformed_or_excessive_journals_fail_before_generation ... ok
test a_swing_survives_a_save_on_every_tick_and_then_leaves_no_trace ... ok
```

## Exact test summaries in execution order

```text
test result: ok. 124 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.93s
test result: ok. 172 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 54.60s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.44s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.43s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.95s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.46s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 15.34s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.38s
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.02s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.45s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.13s
test result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 4.96s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.97s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.44s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.86s
test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.85s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.78s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.43s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 23.54s
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 16.10s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 15.06s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.78s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.30s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.23s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.87s
test result: ok. 25 passed; 0 failed; 8 ignored; 0 measured; 0 filtered out; finished in 8.31s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 14.49s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.13s
test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 10.15s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.66s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 24.76s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.08s
test result: ok. 338 passed; 0 failed; 4 ignored; 0 measured; 0 filtered out; finished in 83.70s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.37s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 25 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 76.84s
test result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 38.52s
test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 2.63s
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 13.04s
test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.85s
test result: ok. 9 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 21.85s
test result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 5.15s
test result: ok. 22 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.46s
test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 19.46s
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.44s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.38s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 15.27s
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 15.75s
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 130.71s
test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.09s
test result: ok. 28 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.38s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 61.99s
test result: ok. 7 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 2.38s
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 14.70s
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 41.11s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.92s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.59s
test result: ok. 20 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 14.92s
test result: ok. 3 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 2.64s
test result: ok. 13 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 8.40s
test result: ok. 1 passed; 0 failed; 8 ignored; 0 measured; 0 filtered out; finished in 48.33s
test result: ok. 17 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 61.05s
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.25s
test result: ok. 4 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 53.46s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 20.77s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.63s
test result: ok. 49 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 38.57s
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 3.99s
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.11s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.34s
test result: ok. 10 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 5.60s
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.24s
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.15s
test result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.77s
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.96s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```
