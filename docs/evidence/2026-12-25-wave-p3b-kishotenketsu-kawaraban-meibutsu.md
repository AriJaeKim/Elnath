# Wave P3-B: Kishōtenketsu Arcs, Kawaraban Broadsheets & Meibutsu/Omiyage (P59, P87, P112)

- Date: 2026-12-25 JST
- Tested commit: `491ff4b4b46943b08c7b0a1ebf4d13d1c40420fb`
- Base: `origin/main` at `de50964b784695699dc91b1e7ac3a90c8dcde5d3`
- Host: Windows 11, CPU-only, debug build (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Commands

| Command | Passed | Failed | Skipped |
|---|---:|---:|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_core -p elnath_sim --all-targets -- -D warnings` | pass (exit 0, 0 warnings) | 0 | 0 |
| `cargo test --locked -p elnath_core --lib chronicle -- --test-threads=4` | 6 (5 unit + 1 `proptest`) | 0 | 88 filtered out |
| `cargo test --locked -p elnath_core --lib notice -- --test-threads=4` | 4 (3 unit + 1 `proptest`) | 0 | 90 filtered out |
| `cargo test --locked -p elnath_sim --lib arc -- --test-threads=4` | 8 (6 in `arc::tests`: 5 unit + 1 `proptest`; plus 2 substring matches in `chronicle::tests`: `editorial_desk_deterministic_tie_breaking_and_archive_integration`, `failed_archive_insertion_leaves_editorial_desk_unchanged`) | 0 | 167 filtered out |
| `cargo test --locked -p elnath_sim --lib chronicle -- --test-threads=4` | 8 (6 unit + 2 `proptest`) | 0 | 167 filtered out |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 140 runtime files, 179 baseline findings, 0 new) | 0 | 11 test-only files skipped |
| `python -I -B tools/lint_hotpaths.py --strict crates/elnath_core/src/chronicle.rs crates/elnath_core/src/notice.rs crates/elnath_sim/src/arc.rs crates/elnath_sim/src/chronicle.rs` | pass (exit 0; 4 runtime files, 0 findings) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings across tracked files) | 0 | 0 |

## Scope and Passes

- **Disjoint leaf modules (6 files total + this evidence doc):**
  - `crates/elnath_core/src/chronicle.rs` (+ `pub mod chronicle;` in `crates/elnath_core/src/lib.rs`)
  - `crates/elnath_core/src/notice.rs` (+ `pub mod notice;` in `crates/elnath_core/src/lib.rs`)
  - `crates/elnath_sim/src/arc.rs` (+ `pub mod arc;` in `crates/elnath_sim/src/lib.rs`)
  - `crates/elnath_sim/src/chronicle.rs` (+ `pub mod chronicle;` in `crates/elnath_sim/src/lib.rs`)
- **4-Phase *Kishōtenketsu* Conflict-Optional Cozy Story Arc FSM (`elnath_sim::arc`, P59):**
  - Monotonic `Ki -> Sho -> Ten -> Ketsu` FSM (`ArcPhase`, `ActiveArc`, `RegionArcSlot`) with zero forced combat (`ResolutionPath::{Craft, Dialogue, Observation, SharedTea, CivicAid}`) and zero failure states across `0..=30` days of dormant `fast_forward_days` (`ArcOutcome::{InProgress, Resolved, GentlyConcluded}`).
  - Zero-allocation Three-Clue Rule validator (`validate_three_clue_graph`) enforcing `>= 3` independent twist-unlocking root clue chains (eliminating shared-prerequisite bottlenecks and soft-locks), `>= 2` distinct root entry `ClueChannel`s, acyclicity, and closed-world `permitted_facts` citation checking (`verify_cited_facts`).
  - Strict memory budget verified in unit and `proptest` suites: compact renamed JSON keys (`ActiveArc` + `ClueSpec`) ensure both exact worst-case max-capacity `Ki` and resolved `Ketsu` arcs (3 independent twist roots, 9 non-twist dependents, 32 extreme-scalar facts, extreme scalars, longest channel/path variants, all 12 clues discovered) fit well within `<= 1_720 B` in both compact JSON and exact postcard v1 wire encoding (standalone and wrapped in `RegionArcSlot`); `RegionArcSlot::idle()` allocates `0` calls / `0 B` heap under `crate::heap::allocated` and adds `0 B` to parent JSON via `skip_serializing_if = "RegionArcSlot::is_idle"` while preserving positional binary round-trip.
  - Checked deserialization via `#[serde(try_from = "Raw...")]` with `#[serde(deny_unknown_fields)]` on `ActiveArc` and `RegionArcSlot` (plus `ActiveArc::from_json` and `ActiveArc::validate`), enforcing the `Ten` twist-clue discovery threshold on `Ketsu + Resolved` outcomes while preserving dormant `Ketsu + GentlyConcluded` outcomes with zero discovered clues, and rejecting tampered phases, insufficient discovered clues, invalid masks, unknown fields, and disallowed resolution paths directly and through parent containers.
- **Zero-Hallucination *Kawaraban* Broadsheets & Zero-Free-Text `NoticeCard` (`elnath_core::{chronicle,notice}`, `elnath_sim::chronicle`, P87):**
  - `BroadsheetIssue` and `HeadlineEntry` (`Copy`, stack-backed `HeadlineList` of `1..=3` entries) composed strictly from typed `BroadsheetTemplate` Fluent keys and integer/ID fields (zero free-text strings), bounded to `<= 512 B` JSON and `<= 96 B` postcard per headline entry and per full 3-headline issue across all `proptest` extremes, plus bounded 20-issue dormant-safe `BroadsheetArchive` (`0 B` omitted when empty in JSON), all hardened with `#[serde(try_from = "Raw...")]` checked deserialization and `#[serde(deny_unknown_fields)]`.
  - `Copy` zero-free-text `NoticeCard` (`NoticeKind`, `NoticeAuthor`, `ItemKind`, integer quantity/quality/price/region IDs, optional `OriginBiome`, `posted_day`, `expiry_day`) and bounded 16-card `NoticeBoard` with `#[serde(try_from = "Raw...")]` checked deserialization, `#[serde(deny_unknown_fields)]`, expiry pruning, and deterministic `(posted_day, id)` ordering, verified to reject invalid quantities, prices, qualities, expiry durations, duplicates, and capacity overflows directly and through parent containers.
  - `EditorialDesk` fixed 32-slot candidate buffer with pure-integer salience scoring, rate limits (`<= 1` `Daily` + `<= 1` urgent `Gogai` per day), insertion-order-independent full-buffer eviction (`eviction_retention_score` + strict total order `compare_eviction`, verified permutation-invariant across `> 32` multi-day candidates including `1,000`-cap ties), atomic archive publication (`publish_daily_into_archive` commits issue number, daily allowance, and stale pruning only after `archive.push` succeeds), and `0` heap allocations / `0 B` in `record_event`, `select_top_headlines`, `publish_daily`, and `publish_gogai` verified under `crate::heap::allocated`.
- ***Meibutsu* Origin Stamp & Distance-Weighted *Omiyage* Reciprocity (`elnath_core::chronicle`, `elnath_sim::chronicle`, P112):**
  - Pure-integer `OriginBiome` (`MeadowValley`, `HighlandPine`, `RiversideStone`, `CoastalMist`) and `MeibutsuStamp { origin_biome, origin_region_id, season_day }`.
  - Pure-integer, overflow-safe `region_distance_q4` and `omiyage_goodwill_bonus_bp(origin_coords, recipient_coords, same_biome, repeat_count)` widened to the full `[i64; 2]` coordinate domain using `abs_diff` and pre-squaring `u128` saturation (`i64::MIN` / `i64::MAX` / `2^62` boundary verified), hyperbolic concave saturation, `+2_000 bp` cross-biome novelty bonus, and geometric repeat-gift halving (`raw >> repeat_count`, `0` at `>= 16` repeats) so infinite identical repeats stay strictly below `2x` initial bonus (preventing day-78 trust saturation), paired with checked-deserialized JSON/binary-safe bounded `OmiyageGiftTracker`.
- **Performance & Good Coding Practices Pass:** Zero floats (`f32`/`f64`), zero `HashMap`/`HashSet`, zero wall-clock calls, zero non-test `.unwrap()`/`.expect()`, `0` findings on `tools/lint_hotpaths.py --strict`, verified `0`-allocation hot paths (`validate_three_clue_graph`, `RegionArcSlot::idle`, `EditorialDesk::{record_event, select_top_headlines, publish_daily, publish_gogai}`), and 24 unique passing unit/`proptest` tests across the 4 new modules.

## Callers checked

None outside unit and `proptest` suites in `elnath_core::{chronicle,notice}` and `elnath_sim::{arc,chronicle}` — Wave P3-B ships strictly disjoint leaf modules so the wave rollup integrator can wire `simulation/`, `atlas.rs`, `elnath_client`, and the four shared documentation indexes (`ARCHITECTURE_MAP.md`, `FEATURE_CATALOG.md`, `SYSTEMS.md`, `BACKLOG.md`) without merge conflicts.

## Limitations

- Disjoint leaf slice only: `simulation/`, `atlas.rs`, `elnath_net`, `elnath_client`, and shared `docs/{ARCHITECTURE_MAP,FEATURE_CATALOG,SYSTEMS,BACKLOG}.md` were intentionally left untouched for the wave rollup integrator.
- Because `postcard` is not a direct dependency of `elnath_core` or `elnath_sim` (and `Cargo.toml`/`Cargo.lock` are kept untouched for `--locked` and disjoint ownership), exact postcard v1 wire-format byte budgets (`<= 1_720 B` active arc, `<= 96 B` broadsheet headline/issue) and positional binary round-trips were verified with an in-module spec-accurate postcard v1 `serde` test codec (LEB128 unsigned varints, ZigZag signed varints, positional struct fields, 1-byte `bool`/`Option` tags, varint enum discriminants and sequence lengths).
- CPU-only debug verification on Windows 11; full workspace tests, GPU/Vulkan runs, and human playtesting were not run in this leaf slice.
