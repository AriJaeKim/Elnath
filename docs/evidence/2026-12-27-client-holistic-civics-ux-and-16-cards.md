# Civics controls and noticeboard access

Verified on 2026-12-28 JST. The branch starts at `f5a696f6e2537770e0a302d1ed28c47be7b6c7d3`. Code and tests are at `847b74e4b846db60605e034c730d9a52b123cfb3`.

## Player controls

| Action | Keyboard | Controller without a trigger bank |
| --- | --- | --- |
| Open or close | B | West |
| Focus | Up / Down | D-pad up / down |
| Change path, preset or card | Left / Right, Tab forward | D-pad left / right |
| Change notice page | PageUp / PageDown | Left / right shoulder |
| Confirm or toggle read-only details | Enter | South |
| Cancel | Esc | East |

The panel opens on Post. B, Tab, L still requests a Pot commission for one item at Q30 and leaves the current path alone. V requires a solo journal. O resolves, L posts. Protocol 13 and its one-shot dispatch path are unchanged. The client shows quantity and quality. It leaves escrow pricing to the simulation.

## Deterministic checks

- The reducer search visits 60 solo and 45 online states from each of 15 opening pairs. Both modes reach all 225 ordered pair changes in at most four directions. From Post, the shortest preset change takes at most one press, Up reaches Resolve and either direction reaches any path in at most two. The test also checks 120 independent single moves. Confirmation is a separate edge. Selection never guarantees acceptance.
- With Notices focused, horizontal moves wrap one card. Shoulders wrap pages of four and clamp the row on a partial page. Breadth-first search across lengths 1 through 16 covers 1,496 ordered pairs. Distances 0, 1, 2 and 3 occur 136, 485, 675 and 200 times. From Post add one Down. Four fixed rows show every ID once per forward page cycle in 68 mode, locale and length combinations.
- Tests cover stable region and ID selection, loss and expiry, duplicate and malformed cards, rewinds, resource replacement, both occupied queue slots, raw pad input, simultaneous buttons, held confirm, cancellation, blur and unplug. The solo harness compares journal changes, digest and save bytes against direct semantic inputs. The in-process Lightyear test checks idle browsing, two identical accepted posts and a rejected resolution. Each action advances the sequence by two including its idle separator.
- The thread-local allocator measured zero allocations or reallocations over 1,200 iterations per case for warmed controller normalization and for isolated Civics input and refresh on populated solo and online boards, both steady and rotating. The online fixture also changes a card price in place. Cold spawn, locale loading, network decode, text shaping and whole-frame allocations are outside the measurement.

## Checks on the code commit

The shell set `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `RUSTC_WRAPPER=""`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Cargo started only at or below 85% RAM and 95% CPU. The 90% RAM stop threshold was never reached.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | PASS |
| `cargo test -p elnath_client civics` | 15 passed, 0 failed, 0 ignored |
| `cargo test -p elnath_client panels` | 53 passed, 0 failed, 0 ignored |
| `cargo test -p elnath_client --bin elnath_client input_owner` | 12 passed, 0 failed, 0 ignored |
| `cargo test -p elnath_client --bin elnath_client input::tests` | 13 passed, 0 failed, 0 ignored |
| `python -I -B tools/audit_provenance.py` | PASS, 60 assets and 898 crates |
| `python -I -B tools/audit_privacy.py` | PASS, 0 findings |
| `git diff --check` and `git diff --check f5a696f6e2537770e0a302d1ed28c47be7b6c7d3 HEAD` | PASS |

Before this commit, compilation caught the Bevy observer signature, a fixture regressed the snapshot tick after an allocation check and Clippy flagged the argument count on the owner system. All three were corrected before the checks above.

The filters overlap. GPU visual checks, physical keyboard and controller playtests, project index refresh and independent blind review are deferred to rollup. Row width checks use the HUD's ASCII advance budget.

## Commission headline correction

Verified `8b0052c8b6ad3abafafcd5171c4fe54f664efe7f` on 2026-12-28 JST. Resident commissions supply item quality and notice commissions supply coins to the same headline. Both locales now show the number without a unit. Notice details still show coin prices. Only the two corresponding locale hashes changed in the provenance manifest.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | PASS |
| `cargo test -p elnath_client civics` | 15 passed, 0 failed, 0 ignored |
| `cargo test -p elnath_client panels` | 53 passed, 0 failed, 0 ignored |
| `python -I -B tools/audit_provenance.py` | PASS, 60 assets and 898 crates |
| `python -I -B tools/audit_privacy.py` | PASS, 0 findings |
| `git diff --check` and `git diff --check HEAD~1 HEAD` | PASS |

The test filters overlap. The separate `python -I -B tools/generate_architecture_map.py --check` reported stale entries for the earlier input and Civics changes. The map refresh remains deferred to rollup.
