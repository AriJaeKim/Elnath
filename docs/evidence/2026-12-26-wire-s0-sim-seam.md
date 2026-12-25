# Live-Wiring Slice S0: Behaviour-Neutral Sim Seam

- Date: 2026-12-26 JST
- Tested commit: `1461fd2c93541a2580568b1520f5dced1e637d1f`
- Base: `origin/main` at `05f00b057dc48e1b32fed93da99fa6cd00f29dd7`
- Host: Windows x86_64, CPU debug/test profile (headless, no GPU)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -j 2 -p elnath_sim` | 392 | 0 | 15 (`#[ignore]` opt-in release profiles, multi-day sweeps, and million-sweep checks; full crate run executed at `8f03273cee80449c8920ebc55daaedb87cf93a26`, with `crates/elnath_sim` byte-identical in `1461fd2c93541a2580568b1520f5dced1e637d1f`) |
| `cargo test --locked -j 2 -p elnath_sim --test living_seam` | 5 | 0 | 0 (re-verified directly on `1461fd2c93541a2580568b1520f5dced1e637d1f`) |
| `cargo test --locked -j 2 -p elnath_net` | 207 | 0 | 11 (`#[ignore]` release profile, live PostgreSQL `ELNATH_DATABASE_URL` checks, and 2-minute WAN soak) |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --save-json crates/elnath_sim/tests/fixtures/e24e76e-session.json` | pass (exit 0) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/simulation/{check,step,persist,state,tests}.rs` and new feature seam modules (`fighter.rs`, `simulation/{progression,mastery,melee,wilds,plots,civics,techniques,duels,sanctuary,living,views}.rs`): exercised by `cargo test --locked -j 2 -p elnath_sim` (392 passed) including all 5 acceptance tests in `crates/elnath_sim/tests/living_seam.rs`.
- `crates/elnath_sim/src/craft.rs`, `session.rs`, `atlas.rs`, `inspect.rs`, `inhabitation.rs`: exercised via byte-identical legacy checkpoint/session round-trips (`248fc13-region.json`, `248fc13-atlas.json`, and base-captured 15,000-tick `e24e76e-session.json`), `Atlas::enable_living()`, `Simulation::in_sanctuary()`, and 24-variant zero-privilege `SeatKind` parity checks.
- `crates/elnath_net/src/server.rs` and `crates/elnath_net/tests/net_perf.rs`: updated mechanical call sites and the `Submit` wire pin (`143 -> 147` B for the +4 B additions on stubbed `CraftAction`/`AdvanceClass`/`SetFocus`) and verified with `cargo test --locked -j 2 -p elnath_net` (207 passed, 0 failed).

## Performance & Good Coding Practices Pass

- **Performance:** Per-tick seam hooks (`mastery::tick`, `melee::resolve`, `wilds::tick`) and `Simulation::in_sanctuary` perform zero heap allocations and pure-integer `i128` distance math. `RegionDelta::living` uses `Option<RefOrBox<'a, LivingRegion>>` (keeping `atlas::Slot` free of enum bloat) and skips serialization via `living_empty`, adding 0 bytes to untouched region/atlas saves. `Duels::valid` uses fixed stack arrays with zero heap allocations.
- **Good coding practices:** `Crafter::serialize` omits default optional fields only when `is_human_readable()` so positional binary codecs (`postcard`) always emit fixed field counts. `OwnerMastery` and `RegionBoard` avoid `skip_serializing_if` for Wave 1 `N0` postcard compatibility. All new persisted structs enforce `#[serde(deny_unknown_fields)]` and strict validation in `adopt()` / `Crafter::valid_with_rules()` (bad data errors, never silent repair).

## Limitations

- All checks were CPU-only headless test runs; no GPU renderer run or human playtest was performed.
- `crates/elnath_client` and workspace documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/ARCHITECTURE_MAP.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) are owned by the integrator and were intentionally left untouched in this slice.
- All 13 stubbed/new one-shot intents still return `NOT_YET_IMPLEMENTED` by design in S0 (behaviour-neutral seam).
