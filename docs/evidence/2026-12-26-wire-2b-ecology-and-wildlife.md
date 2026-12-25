# Live-Wiring Slice 2B: Ecology & Wildlife

- Date: 2026-12-26 JST
- Tested commit: `f555f3be3af45c3f77b4ef032a6837ff69b8ba53`
- Base: `origin/main` at `776ebc2cfa56fbdc36b3ea037d600c6701f27c30` merged with `origin/feat/wire-s0-sim-seam` (`a83ecfdee72ab031c1b2eeb06fb153bf6af81358`)
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim --test wilds --test living_seam --test sim_perf` | 12 (`wilds`: 6, `living_seam`: 5, `sim_perf`: 1) | 0 | 7 (`#[ignore]` opt-in release profiles and multi-day sweeps in `sim_perf`) |
| `cargo test --locked -j 2 -p elnath_sim --lib -- ecology pve` | 20 | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::wilds --test-threads=2` | 4 | 0 | 0 (861 filtered out) |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 248 base keys, 8 panels / 26 panel keys per locale, `wilds`: 12 en-US & 12 ja-JP keys, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` (touched files) | 0 findings in all 5 touched runtime `.rs` files | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/simulation/wilds.rs`, `step.rs`, `ecology.rs`, `pve.rs`: exercised by `cargo test --locked -j 2 -p elnath_sim --test wilds --test living_seam --test sim_perf` (12 passed) and `cargo test --locked -j 2 -p elnath_sim --lib -- ecology pve` (20 passed).
  - Class B `living_rev >= 1` gate verified: at `living_rev == 0`, zero wildlife spawns, zero ecology state is created, `Gather` adds no pressure, `sim_perf` pinned digests stay intact, and legacy checkpoints/recordings (`248fc13-region.json`, `248fc13-atlas.json`, `e24e76e-session.json`) remain byte-identical.
  - Ecology midnight & dormant catch-up verified: `ecology` stays `None` until the first midnight with non-zero `pressure_today`, initializes from `RegionEcology::at_carrying_capacity(biome, day - 1)`, clears `pressure_today`, and `fast_forward` advances all dormant days via `RegionEcology::advance_days` once, matching 30 single active days bit-for-bit. `Gather` at `living_rev >= 1` adds flora pressure (`250` bp) without reducing gather yield.
  - Deterministic spawner & mover verified: up to 8 wildlife members and their refuges derive purely from `(seed, region, index)` and biome via `Shore::dry_near`, strictly outside sanctuary (`!sim.in_sanctuary`), on dry ground, clear of walls. Calm packs persist `0 B` (`wilds` omitted from save). Mover steps `Flee` -> refuge, `Charge` -> threat, and `Recover` -> home strictly through `terrain.walk` at per-profile integer speeds without entering water, walls, or sanctuary.
- `crates/elnath_sim/tests/living_seam.rs`: updated only the `Wilds` struct literal and imports; all 5 existing seam assertions pass including `RegionDelta == EncodedDelta` parity across active stepping and save/restore.
- `crates/elnath_client/src/live/panels/wilds.rs` and `assets/locales/panels/wilds.{en-US,ja-JP}.ftl`: exercised by `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- panels::wilds --test-threads=2` (4 passed) and `tools/audit_locales.py`. Verifies hidden panel & zero meshes at `living_rev == 0`, localized `en-US`/`ja-JP` summary and low-poly presentation-only placeholders with zero replay digest impact at `living_rev >= 1`, 0 steady-state heap allocations in `refresh`, and WCAG 2.1 AA palette contrast.

## Performance & Good Coding Practices Pass

- **Performance:** At `living_rev == 0`, `wilds::tick`, `wilds::record_gather`, and `wilds::midnight_days` return on a single branch with 0 allocations. At `living_rev >= 1`, pure region spawn tables are memoized in a fixed 4-slot thread-local cache keyed by BLAKE3 `region_hash`, `WildlifePack::step` runs allocation-free on fixed stack arrays, and `panels::wilds::refresh` reuses pre-resolved locale templates and `String` buffers for verified `0` steady-state heap allocations.
- **Good coding practices:** Pure integer arithmetic throughout `elnath_sim` (zero floats, zero `HashMap`, zero `.unwrap()`/`.expect()` in runtime code; 0 findings in `tools/lint_hotpaths.py`). `Wilds` enforces `#[serde(deny_unknown_fields)]`, bounds checks in `Wilds::valid`, and `skip_serializing_if` pruning so calm/undisturbed packs emit `0 B`. `panels/wilds.rs` is strictly read-only/presentation-only with zero simulation or `sound.rs` mutations.

## Limitations

- **`Charge` applies no combat damage in Slice 2B:** wildlife charges steer toward the committed threat via `terrain.walk` (aborting to `Recover` if the target enters sanctuary) and intentionally deal `0` damage because combat damage resolution belongs to Slice 2A's melee resolver.
- All checks were CPU-only headless test runs; no GPU renderer run or human playtest was performed.
- Workspace index files (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) and `atlas.rs`, `persist.rs`, `craft.rs`, `live.rs`, `sound.rs` were intentionally left untouched per slice ownership.
