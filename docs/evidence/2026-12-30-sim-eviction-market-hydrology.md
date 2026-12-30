# Engine Stream 11: eviction selection, seller settlement and flood seeding

- Date: 2026-12-30 JST
- Tested commit: 1f44b18b8b9a5b3b17260d9e5ec06c99b11a7c2a
- Base: main at f7461e52f89b274c8141be647783b704d85338a5
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=4`

## Rebase

All four Rust files in 9a11cb71f333f24e9f167ded4cfb25376636c943 are byte-identical to tested commit 1f44b18b8b9a5b3b17260d9e5ec06c99b11a7c2a (passed/failed/skipped: elnath_sim 597/0/21, elnath_worldgen 107/0/6). Rust tests were not rerun locally after the disjoint rebase onto 51da2edf. Headless CI will run them again.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim -p elnath_worldgen --lib --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim -- --test-threads=2` | 597 | 0 | 21 ignored |
| `cargo test -p elnath_worldgen -- --test-threads=2` | 107 | 0 | 6 ignored |
| `python -I -B tools/generate_architecture_map.py` | pass | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0, map is current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (0 errors; 60 assets, 898 crates) | 0 | 0 |
| `git diff --check origin/main` | pass (exit 0) | 0 | 0 |

One extra run checked that the seller test detects the old behavior. With the per-seller sum removed from `market.rs`, `buy_fills_check_each_sellers_own_proceeds_at_the_coin_limit` failed with `Seller coin balance overflow`, and the other two `coin_limit` tests passed. The source was restored afterwards. Those two cover boundaries that already held.

## Callers checked

- `Atlas::trim`, called by `Atlas::step_with_refund_policy` and `Atlas::unload_dormant`: the dormant tests (crossings, a refused landing, forced unloads, restore and digest equality) and the `elnath_sim` atlas suites. `eviction_victims` is compared with the previous full sort for 0 to 40 entries, every `keep` count and two input orders.
- `OrderBook::place_buy_order_into`, reached through `OrderBook::execute` and the `Simulation` order-book commands: the three new `coin_limit` tests and the existing market suites. The sell path, `place_sell_order_into`, already summed the selling owner's own net proceeds and is unchanged. It has a new boundary test.
- `priority_flood`, called by `HydrologyBake::bake_with_config`: compared with a copy of the previous flood on random grids for every shape from 1x1 to 12x12 and on 20 generated regions (five seeds, four coordinates). Both the filled elevations and distances, and the bake outputs derived from them, match.

## Limitations

- No timing was measured. The dormant list is about `DORMANT_LOADED_MAX` (8) long in play, so partial selection is not a meaningful speedup. Perimeter seeding removes an interior scan that is small beside the flood itself.
- The equivalence tests sample seeds and shapes. They do not enumerate all regions. Output equality for other grids rests on each heap key being unique, so pop order does not depend on insertion order.
- The settlement change alters one outcome: a buy that the combined-gross bound refused, although every seller could be credited, now settles. It needs a seller balance near `u64::MAX`. A journal that recorded such a refusal would replay differently. Save encoding is unchanged.
- Buyer-side escrow overflow cannot be reached from a valid book, because `coins + escrowed_coins <= u64::MAX` is an invariant. The buyer test settles at that limit instead.
- Not changed: `resident_committed_items` does not count items escrowed in a resident's own sell orders, so cancelling one can leave a resident above `resident_inventory_cap`. This was read from the source and not tested.
- `elnath_client` and the other crates were not built or tested. No public API changed. No GPU run or playtest.
- After the base, `main` advanced to 51da2edf11e7391f52f7ad8452dce69216030106. A trial merge reports conflicts in `docs/ARCHITECTURE_MAP.md` and `docs/BACKLOG.md`. The combined head was not tested.
- No independent blind review has run on this head.
