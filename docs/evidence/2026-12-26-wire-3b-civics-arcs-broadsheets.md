# Live-Wiring Slice 3B: Story Arcs, Kawaraban Broadsheets, Noticeboard & Omiyage

- Date: 2026-12-26 JST
- Tested commit: `ea8efe41417110185dc3c4dc71728316dfa72ab1`
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30` merged (`--no-ff`) with `origin/feat/wire-s0-sim-seam` at `a83ecfdee72ab031c1b2eeb06fb153bf6af81358`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -j 2 -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test civics --test living_seam` | 15 (`civics`: 10, `living_seam`: 5) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --lib -- simulation::civics` | 5 | 0 | 0 ignored (241 filtered out) |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::civics` | 3 | 0 | 0 ignored (861 filtered out) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 248 base + 64 panel keys per locale, 50 `civics` keys in `en-US` and `ja-JP`) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `git diff --check` | pass (exit 0) | 0 | 0 |

## Acceptance tests verified

- `rev_0_worlds_publish_nothing`: verifies `InvestigateClue`, `ResolveArc`, and `PostNotice` return `Err(NOT_YET_IMPLEMENTED)` at `living_rev == 0`, stormy multi-day stepping publishes zero broadsheets, spawns zero arcs, and persists 0 bytes of `living`/`civics`/`broadsheets`/`omiyage`.
- `same_day_gives_the_same_issue_after_restart`: verifies mid-day save/restore persists bounded `events_today` and publishes identical `BroadsheetArchive` issues and simulation digests at midnight.
- `active_and_dormant_regions_publish_identical_archives`: verifies an `Atlas` region left dormant across 3 days and caught up via `Atlas::cross` -> `Simulation::fast_forward` publishes the exact same `BroadsheetArchive`, `RegionArcSlot`, and `events_today` as active 60 Hz day-by-day stepping (plus `simulation::civics::tests::active_and_fast_forward_publish_identical_archives_and_gentle_arc_settle` covering 16 days through `GENTLE_SETTLE_DAYS` gentle arc conclusion).
- `notice_reward_is_paid_exactly_once`: verifies `PostNotice` reserves the poster's coins at posting time, concurrent same-tick `Gift` deliveries pay a one-unit bounty exactly once in deterministic slot order, follow-up gifts pay 0, and total coins are strictly conserved (plus `expired_notice_prunes_at_midnight_and_refunds_escrow` verifying midnight `prune_expired` and escrow refund).
- `multi_unit_bounty_pays_each_deliverer_and_refunds_only_the_remainder`: verifies a three-unit card pays two different players one share each, pays nothing for the poster's own gift, survives save/restore with a partial escrow, and refunds only the unpaid share on expiry (plus `unpaid_bounty_shares_sum_to_the_exact_price` for prices that do not divide evenly).
- `offering_notice_is_rejected_without_touching_inventory`: verifies `NoticeKind::Offering` returns "Offering notices are not yet available" and leaves the poster's inventory unchanged.
- `simulation::civics::tests::meibutsu_notice_accepts_only_items_from_the_wanted_biome`: verifies local and wrong-origin items do not fill a `MeibutsuWanted` card and an item from the wanted biome does.
- `simulation::civics::tests::storm_across_midnight_never_repeats_an_event_in_consecutive_issues`: verifies, in active stepping and dormant `fast_forward`, that every headline was buffered before midnight and no event ID appears in two issues. Restoring the previous midnight order makes this test fail.
- `simulation::civics::tests::aborted_post_still_reports_a_pruned_zero_escrow_notice`: verifies a post that aborts after pruning a zero-escrow card still reports the civics change, so the cached `living` bytes are rebuilt.
- `arc_can_be_resolved_without_combat`: verifies Three-Clue investigation (`Ki` -> `Sho` -> `Ten`) and peaceful non-combat `ResolveArc` (`ResolutionPath::SharedTea` -> `Ketsu`), followed by midnight `ArcResolved` broadsheet publication.
- `omiyage_meibutsu_bonus_applies_only_at_rev_1`: verifies distant resident-crafted gifts record `OmiyageGiftTracker` history, grant extra omiyage trust, and emit `MeibutsuArrived` only when `living_rev >= 1`, leaving rev-0 gifts untouched.
- `every_headline_key_exists_in_both_locales`: verifies 1:1 key and placeholder parity across `assets/locales/panels/civics.{en-US,ja-JP}.ftl` for all 12 `BroadsheetTemplate` keys, both `EditionKind` keys, all 4 `OriginBiome` keys, all 6 `NoticeKind` keys, all 4 `ArcPhase` keys, and all 5 `ResolutionPath` keys.
- `live::panels::civics::tests::*` (3 tests): verifies toggle/open/close lifecycle, `QueuedIntent`-only submission of `InvestigateClue` / `ResolveArc` / `PostNotice`, Studio suppression, populated `CivicsView` formatting, and Fluent rendering of every civics key in both `en-US` and `ja-JP`.

## Callers checked

- `crates/elnath_sim/src/simulation/check.rs` and `step.rs`: `InvestigateClue`, `ResolveArc`, `PostNotice`, `Gift` (rev>=1 notice payout, commission/shortage broadsheet hooks, and meibutsu/omiyage bonus), per-second weather/shortage/dusk event recording, and midnight `civics::midnight_region` (run before the new day's first event is recorded) in both `step_with_decisions` and `fast_forward`; exercised by `civics` (10), `living_seam` (5), and `simulation::civics` (5).
- `crates/elnath_sim/src/chronicle.rs`: `EditorialDesk::for_archive` and `EditorialDesk::record_bounded`; exercised via multi-day broadsheet publication and restart tests.
- `crates/elnath_sim/src/simulation/views.rs`: `civics::view` -> `RegionBoard::civics`; exercised by `civics`, `living_seam`, and `panels::civics` tests.
- `crates/elnath_client/src/live/panels.rs` -> `panels::civics::register`: panel toggle (`B`), selection cycle (`Tab`), and `QueuedIntent` submission (`V` / `O` / `L`); exercised by `panels::civics` (3 tests).
- `assets/locales/panels/civics.{en-US,ja-JP}.ftl`: loaded by `dialogue::Speech` and audited by `tools/audit_locales.py`.

## Performance & Good Coding Practices Pass

- **Performance:** `EditorialDesk::for_archive` and `EditorialDesk::publish_daily_into_archive` use stack arrays with zero steady-state allocations; `events_today` is strictly bounded to `MAX_EDITORIAL_CANDIDATES` (32) and deduplicates daily weather events in-place without clearing `encoded.living` on duplicate seconds. `prune_and_refund_expired` uses a stack `[u64; MAX_NOTICES_PER_REGION]` array with zero heap allocations. The client Civics panel spawns zero UI entities while closed and skips text mutations via a local `RenderCache` when `CivicsView`, selection, and `Speech` are unchanged.
- **Good coding practices:** Strict `living_rev == 0` gating preserves byte-identical legacy saves (`0 B` added when untouched). All new persisted fields (`events_today`, `omiyage`, `notice_escrows`, `next_notice_id`) enforce `#[serde(deny_unknown_fields)]`, omit empty defaults in JSON, and are validated in `Civics::valid(day)` (bad data errors rather than silent repair). Noticeboard coins are withdrawn before posting, paid out one share per delivered unit, and any unpaid remainder is refunded on expiry. `Civics::valid` requires each escrow to equal its unpaid shares. Per-second ambient broadsheet events depend solely on `WorldClock` and population so active 60 Hz stepping and dormant `fast_forward` never diverge. The client panel never mutates `Simulation` directly and submits all intents through `QueuedIntent`.

## Limitations

- Live activation requires `enable_living()`, which is wired in `Wire N0`/rollup. Until then worlds stay at `living_rev == 0` and civics intents are rejected.
- `deposit_market_coins` has no production caller yet, so the panel's Commission presets need market coins the player already holds until economy deposit wiring lands.
- `Offering` notices are rejected until item escrow and collection are built.
- A storm that spans midnight is recorded as one event per day, so consecutive issues can each carry a storm headline for their own day. No single event is published twice.
- All checks were CPU-only headless test runs; no GPU renderer run or human playtest was performed.
- Online multiplayer replication of `RegionBoard::civics` belongs to Wave 1 `N0`; in online sessions without a local `RegionJournal`, the Civics panel displays empty defaults while still submitting actions via `QueuedIntent`.
- Masterwork crafting broadsheet events expose `civics::record_event` cleanly for rollup with Slice 1B (`CraftAction` mastery), without modifying unrelated `step.rs` arms.
- Workspace documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are refreshed at wave rollup rather than per slice.
