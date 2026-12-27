# Farmer recipe choice and gift warning (F27)

- Date: 2026-12-28 JST
- Tested commit: 42f05a22a1ba586eb4c334e04844a05b86cf7a70
- Base: `main` at 5dad7d1976338dc015f9216a77a65789d111143f
- Host: Windows 11 Pro, Ryzen 7 7800X3D, debug, one build job and one test thread

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- --test-threads=1` | 1114 | 0 | 9 ignored: 6 timing profiles or benchmarks, 2 need Vulkan and the bundled VRM, 1 needs an audio output |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass, exit 0 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `git diff --check 5dad7d1976338dc015f9216a77a65789d111143f..HEAD` | pass, exit 0 | 0 | 0 |

## Callers checked

- `recipe_choice` and `still_needed`, called by the order row in `hud.rs`: `farmer_choice_grid` covers 1,224 decisions. 306 show the choice, 210 have the materials, 8 lack room, and 480 recipe and flip pairs are feasible. It also flips the shortage both ways.
- `newest_gift` and `GiftView::status`, called by the gift row and by the G press: `gift_uses_last_stamped_slot` covers 54 pack and order cases (12 no craft, 5 fit, 30 gift only, 7 unknown).
- `Controls::intent`, called by solo `advance` and connected `send`: `gift_edge_checks_displayed_item` covers 46,656 pairs of shown and current state. 140 give and 46,516 do not. It also covers another maker, another purity, a shifted slot, midnight, a filled order, 8 m against 2 m and a queued action.
- Solo `advance`: `a_stale_press_is_spent_and_the_next_one_gives_in_solo_play` holds G after a changed item, sees no gift, then gives on a new press. Its journal and world match a run without the spent press.
- Connected `receive` and `send`: `owner_gap_does_not_spend` presses G during a gap in owner state, leaves a press waiting when a gap starts, and changes the shown item. None spends the item. The next press does. `a_missing_or_contradictory_order_is_unknown_not_filled` covers a missing entry, an impossible order, midnight, another world and another region.
- `hud::refresh`: `order_and_gift_rows_change_without_allocating_or_rewriting` measures 0 allocations and no `Text` write over 60 unchanged refreshes, and 0 allocations when either row changes. A new maker with the same text updates the recorded item without a write.
- `Spending::expire`, called by `send`: `an_answered_spend_does_not_hold_gifts_forever`.

## Limitations

- No GPU run, hidden or visible, and no person played it. Row widths are checked by the character budget tests only.
- GPU frame time was not measured. The change adds no draw calls or meshes. CPU time per tick was not measured, only allocations.
- `elnath_sim` and `elnath_net` tests were not run on this commit. Neither crate changed, and Protocol 13 and the save format are unchanged.
- The order of shortage loss and filled days inside `Routine::fill` is private to `elnath_sim`, so no new test covers that trace. The client tests cover the resulting orders.
- A connected gift waits until earlier spends are settled. If the server has answered them all but the pack never shows the change, the wait ends after 5 seconds and confirms no gift.
- `tools/test_audit_locales.py` (key count 251 to 259) and `assets/PROVENANCE.json` (two locale hashes) changed because of the 8 new keys per language.
- The feature catalog, systems list and backlog are left for the rollup.
