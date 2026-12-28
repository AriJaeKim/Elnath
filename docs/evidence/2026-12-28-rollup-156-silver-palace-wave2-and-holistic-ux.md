# Silver Palace streets and hair, ford, gift and gather forecasts

- Date: 2026-12-28 JST
- Tested commit: `e5374321b3cd48212d67662f3ffad5d2c714b813`
- Review fix commit: `900268e1574fc26dba973b5a7fd3b7bfbb27c444`, tested separately in [Review fixes](#review-fixes)
- Base: `main` at `8c869b26546f09d03282b6ebc42b942045cfff8e`
- Host: Windows 11, RTX 2080 Ti, driver 621.40, unoptimized dev and test profiles with debug info off

**Two of the three hidden Vulkan suites fail: `qa_suite` 3 of 3 and `motion_qa` 4 of 8.** The same seven tests fail on the base with the same values. See [GPU failures](#gpu-failures).

## Inputs

Each remote tip matched its pinned object ID before merging. The seven merges used `--no-ff` with `rerere` off, in this order. The tested commit follows them with the refreshed indexes and the regenerated map. The next commit adds only this report.

| Slice evidence | Verified tip |
|---|---|
| [Ford arrival preview](2026-12-28-sim-holistic-f30-ford-arrival-preview.md) | `6ba02f4f72bd7a5488b5e0f250fad837c38eb52b` |
| [Farmer order and gift warning](2026-12-28-client-holistic-f27-farmer-gift-warning.md) | `57fa94e056d6eb084cd7e9f6fd59119c01f0b686` |
| [Wilds gather forecast](2026-12-28-sim-client-holistic-f13-wilds-gather-forecast.md) | `a8a6c8e876dceffbf43e7b56ddbb2bdad25c13d5` |
| [Victorian facades](2026-12-28-lookdev-silver-palace-victorian-facades.md) | `838a8454aa82a4d81de84ffeace21d3c456fdf45` |
| [Lamp halo and shaft](2026-12-28-lookdev-silver-palace-lamp-halo-shaft.md) | `9478947b9d8205670916da62ba196d525074ac8e` |
| [Wet cobble reflections](2026-12-28-lookdev-silver-palace-wet-cobble-reflections.md) | `3301a2f917a56909f8605a29ee4a8fbd666ee786` |
| [Hybrid hair sheen](2026-12-28-lookdev-silver-palace-hybrid-hair-sheen.md) | `a31a78b0f34ca2b00ea3f1fdad4430c628c2609e` |

Three files conflicted:

- `tools/test_audit_locales.py`: the key counts now cover both sides, 259 base and 242 panel keys per locale.
- `crates/elnath_client/src/facade.rs`: kept the `TERRACOTTA` constant from the facade slice and the `pub(crate)` `PLASTERS` that the reflections read.
- `docs/ARCHITECTURE_MAP.md`: regenerated.

The privacy audit first failed on host names in the lamp, wet cobble and hair reports. The tested commit replaces them with the operating system name. The names remain in the slice branches' history.

## Commands

The build used `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, an empty `RUSTC_WRAPPER`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0` and `RUST_TEST_THREADS=1`. Clippy used its own target directory. At most two heavy jobs ran at once, and the GPU suites ran one at a time with nothing else building. RAM was at or below 85% and CPU at or below 95% before each heavy gate, and `llama-server.exe` was not running before each GPU suite. Across the session RAM peaked at 84.8%, and 16 of 1,029 samples were above 95% CPU.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=1` | 1,027 in 82 targets | 0 | 39 marked ignored |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1,160 | 0 | 9 marked ignored |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0), 12 shaders, 0 warnings | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0), 259 base and 242 panel keys per locale | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 9 | 0 | 0 |
| `git diff --check 8c869b26546f09d03282b6ebc42b942045cfff8e..HEAD` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` | 0 | **3** | 0 |
| `cargo test --locked -p elnath_client --test render_qa -- --ignored --nocapture --test-threads=1` | 4 | 0 | 0 |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | 4 | **4** | 3 filtered out, not marked ignored |

Output SHA-256: four-crate tests `de3a639974f016a827df0af63c5b1fa1e8cf7f4118b710d13b1de0f82fccb0c6`, client tests `4b786d76381b5a941c3c75732d6773ed9ac8a1692611123216be48a95c5cdb35`, `qa_suite` `809ed44449061a1c8d69f4dc54d59a9583223699222003f7720842084a2e0258`, `render_qa` `c32a13a56942288f9d60987321915df44f4cc4266af8ebf4bb56b34499be9377`, `motion_qa` `e4634aa7cbfe62d7b64fc2631b86ca42283beff215a7b675e81ac3b8d13b1f5f`.

## Review fixes

Commit `900268e1574fc26dba973b5a7fd3b7bfbb27c444` fixes three blind-review findings. The runs below are on that commit. The table above and the GPU sections stay as measured on `e5374321`.

| Finding | Fix |
|---|---|
| P2: `Spending::expire` let G go 5 s after an answer, even if the pack had not arrived | The timer is gone. `Owner.settled` in `elnath_net` moves only on the ordered channel: a full owner state, a ledger delta or an ordered ack. G stays blocked until it reaches the spend. A new slot, a new world or a disconnect still clears open spends. |
| P3: `docs/SYSTEMS.md` overstated what waits | It now says only G waits for the confirmed pack. |
| P3: seven Vulkan failures were not tracked | `docs/BACKLOG.md` lists them under #156. |

No wire format changed. This replaces the 5 s wait described in the [farmer order and gift slice report](2026-12-28-client-holistic-f27-farmer-gift-warning.md), which is left as written.

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1,161 | 0 | 9 marked ignored |
| `cargo test --locked -p elnath_net -- --test-threads=1` | 277 | 0 | 12 marked ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0) | 0 | 0 |
| `git diff --check 8c869b26546f09d03282b6ebc42b942045cfff8e..HEAD` | pass (exit 0) | 0 | 0 |

Output SHA-256: client tests `7db5e38196290f5812a194314530c2640006236e6068b414051f7df63f4bdda3`, `elnath_net` tests `434154bfcad12f7583f27ccb031b3e26781288310837526441712aeabb3b98d3`.

New tests: `only_ordered_messages_settle_a_submission`, `only_a_pack_from_after_the_answer_frees_g`, `another_seat_or_world_forgets_open_spends` and `a_craft_replaced_before_it_ran_does_not_hold_g`. `a_connected_craft_blocks_g_until_the_server_settles_it` now holds the ordered channel back for over 6 s and checks that G stays refused. Two tests of the removed timer were deleted: `an_answered_spend_does_not_hold_gifts_forever` and `a_late_answer_starts_its_own_wait`.

This pass changed no shader and no rendering code. The GPU suites were not run again; `render_qa` 4 of 4 comes from `e5374321`. The `elnath_core`, `elnath_worldgen` and `elnath_sim` tests were not run again because those crates did not change. One CPU reading of the whole host was 100% and others were above 95% while building; five later 2 s samples were 17% to 33%.

## GPU failures

The seven failing tests were run again on the base in a separate worktree. All seven fail there too, with equal values.

| Tests | Failure on the tested commit and on the base |
|---|---|
| `qa_suite`: `hidden_holdout_keeps_the_aster_colour_check`, `hidden_holdout_matches_solo_replay`, `hidden_suite_matches_solo_replay` | The client reports replay digest `61968e1a…` and the test's own replay gives `6f473314…`. The client had already written its captures. The assertions after the digest did not run. |
| `motion_qa`, Yura: `hidden_stock_matches_each_solo_tick`, `hidden_xpbd_preserves_yura_lengths_and_replay`; Aster: `hidden_stock_keeps_the_aster_override`, `hidden_xpbd_preserves_breathing_aster_lengths_and_replay` | `joint_continuity_pass`: hips jump at frame 150 by 193.2 rad/s (limit 12). Two of the four also report left foot at frame 152 by 37.8 rad/s, the other two left shin at frame 321 by 33.7 rad/s (limit 20). |

The likely cause of the first group is that `qa_suite.rs` replays `Simulation::new` while the client loads the living atlas. `motion_qa.rs` moved to the atlas on 2026-12-25 and `qa_suite.rs` did not. This was not proven with a fix. The cause of the hip jump is unknown.

Base output SHA-256: `qa_suite` `d16ab00fd2a67361ee93fb6fd9e9c1bcf87b761a77bccc6377a2260f8705c453`, `motion_qa` `e75d8528282274274ca4a88fee5750fd0294d9f9f5250a2f77f4f961bd4c1a7a`.

## Rendering

The client rendered with the changed `cone.wesl`, `masonry.wesl`, `silk.wesl` and `facade.rs` on Vulkan. A keyword search of the three logs found no shader, pipeline or validation error. `render_qa` passed its hole, shade, noir look and GPU clock checks. An agent looked at three `qa_suite` captures (Dusk/Rain facade, Night/Rain plaza, Midday/Clear back side) and saw no missing material or broken geometry.

The GPU clock test read p95 from 33.1 to 50.0 ms at 1920×1080 over 15 cases. This is an unoptimized build and was not compared with the base. It neither meets nor disproves the 16.6 ms target, which needs a release build.

## Callers checked

- Terminal `board` → `Game::ford_preview`.
- Desktop order and gift rows and G → `recipe_choice`, `newest_gift`, `Controls::intent`.
- Solo wilds panel → `Simulation::wilds_tonight`.
- `scenery::spawn` → `Facade::build` → `Profile::of`.
- `atmosphere::spawn` and `attach_missing_cones` → `GaslampCone`.
- `masonry::soak` → `pack_wall_blockers` → `masonry.wesl`.
- `silk::dress` → `silk.wesl` `hair_ring`.

## Limitations

The digest checks in `qa_suite` and the continuity checks in `motion_qa` give no assurance for this rollup until the failures above are fixed. The shared backlog lists them under #156. No human playtest, motion review, release-build GPU timing or live PostgreSQL run was performed. The ford forecast is terminal only and the flora forecast is solo only. Wet paving mirrors flat wall colors, not windows, doors, roofs or lamps. Independent review of the combined head is outside this run.
