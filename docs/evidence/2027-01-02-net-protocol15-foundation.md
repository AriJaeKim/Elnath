# Fights, harvest pressure and plot sites in Protocol 15

- Date: 2027-01-02 JST
- Tested commit, after the review fixes: 64b467b987c70959f7db46dee1b946003cfca5ad
- Base: `main` at b1a0ba80a5f9f8c046bffad40c57a383f52ffa5a
- First tested commit, before the rebase: a079711049930f25f512c9f15ef3a9d926d6f53d on a8c3cd1f8370ce8a87656197091e6280e1c0907f
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

`PROTOCOL_ID` goes from `0x454C_4E41_5448_000E` to `0x454C_4E41_5448_000F`. The one bump covers three additions:

- `ActorAction`, a replicated component on player bodies only.
- `WildsView::pressure`, sent with the board.
- `OwnerState::plot_sites` and `OwnerLedgerDelta::plot_sites`, sent when the region changes.

## Review fixes

- `OwnerState::plot_sites` and `OwnerLedgerDelta::plot_sites` fail to decode with more than `MAX_REGION_PLOTS` (4) entries.
- A `REGION` delta applies its region and plot sites together. The client rejects a crossing that lacks either one, whole.
- `WildsView::pressure` fails to decode when a rate is above 10,000 basis points.
- `tools/test_audit_save_compat.py` expects Protocol 15. Its Protocol 14 pins had failed CI.

## Commands after the review fixes

The `elnath_net` and Python tests ran just before the commit, on the same files. The rest ran on the commit or the same files.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_net --no-fail-fast -- --test-threads=2` | 302 (33 targets) | 0 | 13 ignored, opt-in |
| `cargo test --locked -p elnath_sim wilds -- --test-threads=2`, run as `--lib --bins` and `--test '*'` | 5 | 0 | 1 ignored, 676 filtered out |
| `cargo test --locked -p elnath_sim --test wilds --test living_seam -- --test-threads=2` | 19 | 0 | 0 |
| `cargo check --locked -p elnath_client --tests` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p <file>` for each of the 27 files CI runs | 530 | 0 | 0 |
| The same for `test_textures.py`, which CI leaves out | 0 | 1 import error: this host has no Pillow | its tests did not run |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

The filter in the fourth row matches no test in `tests/wilds.rs`, so the fifth row runs that file by name.

## Commands on the first tested commit

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --no-fail-fast -- --test-threads=2`, run as three commands that together cover its 35 targets | 659 | 0 | 22 ignored, opt-in |
| `cargo test --locked -p elnath_net --no-fail-fast -- --test-threads=2` | 298 (33 targets) | 0 | 13 ignored, opt-in |
| `cargo test --locked -p elnath_net --lib first_site_read_cost -- --ignored --nocapture` | 1 | 0 | 0 |
| `cargo check --locked -p elnath_client --tests` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client online:: -- --test-threads=2` | 7 | 0 | 1656 filtered out |
| `cargo test --locked -p elnath_client --bin elnath_client panels:: -- --test-threads=2` | 79 | 0 | 1584 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

The `elnath_sim` split was `--lib --bins` with five integration tests (414 passed, 5 ignored, 8 targets), the other 26 integration tests (245 passed, 17 ignored) and `--doc` (no tests, 1 target).

An earlier `elnath_net` run, before the tested commit, had 297 passed and 1 failed. `owner_prefix_without_the_help_trailer_works_in_both_directions` keeps its own copy of the `OwnerState` layout, which lacked `plot_sites`. The copy was corrected.

## What the new tests show

- Version: `protocol_14_token_and_handshake_are_refused_by_protocol_15_server`.
- Fight over the network: `another_client_sees_each_change_of_a_fight_once` has one client watch another player fight a Training Spirit.
- Traffic: `a_steady_action_is_neither_written_nor_resent` and `a_stationary_owner_is_never_sent_its_region_again`.
- Plot sites: `plot_sites_are_those_of_the_region_on_join_crossing_and_reconnect`. `no_sites_are_kept_for_a_world_without_the_living_rules` covers other worlds.
- Bounds: `more_plot_sites_than_a_region_can_have_are_refused`, `harvest_pressure_above_the_whole_stock_is_refused` and `a_wilds_view_with_pressure_out_of_bounds_is_refused`.
- Crossing: `a_region_and_its_plot_sites_apply_together_or_not_at_all` and `a_crossing_replaces_the_plot_sites_or_is_rejected_whole`.
- Scope: `residents_and_wildlife_have_no_action`.
- Derivation: 13 `action_view` tests cover strike phases, guards, guard breaks, evades, clashes, flinches, staggers and the first sight of a fight. `watching_a_fight_changes_neither_the_save_nor_the_digest` covers state.

## Callers checked

- `ActionTracker::observe` and `view`: called by `ZoneServer::publish` after `cells.place`. Exercised by the `protocol15` server tests.
- `ZoneView::read`: fills `actions`. Exercised by the fight test.
- `wilds::view_into`: fills `pressure` for the board. `only_successful_flora_harvests_add_pressure_across_restore` checks it on the board after a harvest. `tests/mastery_wire.rs` checks that it encodes and decodes. No test harvests on a live server and reads the pressure on a client.
- `Simulation::plot_site_views`: called by `PlotSites::of` from `Seat::update_owner`. Exercised by the join, crossing and reconnect test.
- `OwnerState` and `WildsView` constructors in `elnath_client`: compiled. The `online::` and `panels::` tests ran.

## Performance pass

- Wire size, from `what_protocol_15_added_stays_small`: `ActorAction` is at most 4 B. `pressure` is 3 B and 6 B in the two cases tested. Four sites at the farthest corners with maximum flow are 33 B.
- The pinned owner message in `net_perf` grew from 1560 B to 1592 B. The `Submit`, world message, atlas file and seat file pins did not move. Two zone state hashes and the token and revocation hashes did.
- `OwnerTickAck` is unchanged and still fits 24 B.
- `ActorAction` is written only when it changes.
- The first read of a region's sites took 6.4 to 18.1 ms over 8 seeds. Later reads took 0.5 to 4.3 us. Debug build, one run per seed, not a benchmark. A 60 Hz tick is 16.7 ms, so one debug sample exceeded it.
- Release `profile_net` was not run, so there is no before and after figure for publication time.

## Good coding practices pass

- The derivation is a pure reader in `elnath_sim`. It changes no simulation state, journal, replay or save format.
- `REGION` and `BOARD` are reused because all 16 ledger bits were already taken.
- No new dependency and no `unsafe`.
- Independent blind review: the first round asked for the fixes above. The fixed commit has not been reviewed again.

## Limitations

- Wire only. No client panel, pose or cue reads the new data, so a player sees no change.
- The wire carries no facing or dodge direction. The blow that defeats a player is not reported. A broken guard is reported as struck.
- No real strike can clash with a Training Spirit today. The clash test builds the tie by hand.
- The first site read runs on the publish thread at a join or crossing. Sites are kept for the life of the server and never evicted.
- The rest of the client suite and the ignored tests other than `first_site_read_cost` were not run. There was no GPU run or human playtest.
- The full `elnath_sim` suite and the client tests ran only on the first tested commit.
