# Market fees on matched value and atomic expiry

- Date: 2026-12-31 JST
- Tested commit: 576526564aae94217a97b6949a82c3f8de834a85
- Base: origin/main at 09389839bfe431c5a18938ea4a29535b3cda21f4
- Host: Windows x64, Intel Core i7-11370H, unoptimized dev/test profiles

## Commands

Cargo used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim` | 611 | 0 | 21 opt-in profiles, stress and large sweeps |
| `cargo test -p elnath_sim --test npc_memory_and_markets profile_npc_memory_and_order_book -- --ignored --nocapture` | 1 on each revision | 0 | 7 filtered per run |
| `python -I -B tools/generate_architecture_map.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

Both placement paths and the seller overflow preflight share the same integer fill arithmetic. Tests cover a one-coin sale, 16 coins on 64 units at 10, distinct resting orders, item receipt sums and ledger conservation. The simulation tests exercise order commands, legacy saves and restored books. Direct expiry tests compare serialized state across restore, check both partial refunds, retain equal-price priority and reject short aggregate escrow before the first credit.

## Performance and coding practices

The 2,000-operation placement and matching profile measured 13.614 us/op on the base and 8.115 us/op on the tested commit. Both measured 2,011 heap calls and 500,528 bytes. Single debug runs are timing samples only. The warmed allocation test ran in the suite. Receipt splitting uses an iterator. Explicit expiry scans at most 4,096 orders and reuses match scratch. A nonempty batch runs the existing invariant check (including a temporary escrow map) and cancellation logic. No new dependency or wire field.

## Limitations

Expiry uses the existing 14-day shelf life. The headless caller must invoke it before matching. No automatic clock hook, expiry benchmark, GPU run or human playtest. CI and independent review pending at handoff.

## Rebase provenance

- Rebased onto origin/main af6a7bd80b352b3c06275c9272198ce910e52255 (Commit 1 rebased SHA: ece2d498).
- Resolved docs/ARCHITECTURE_MAP.md (regenerated) and docs/BACKLOG.md (merged by hand); verified generate_architecture_map.py --check, audit_privacy.py, and git diff --check origin/main..HEAD pass on exact HEAD.
- Verified git diff 57652656 ece2d498 -- crates/elnath_sim/src/market.rs is empty (bit-identical to tested commit 57652656; 09389839..af6a7bd8 touched only combat/melee/craft/dodge and docs). Full headless clippy and tests run on exact HEAD in GitHub CI.
