# Wave P2-B: AI Inhabitation Foundation (`P71`, `P76`, `P86`)

- Date: 2026-12-25 JST
- Tested commit: `e13a5dd58bb1eea28391f564f4d5e36cd5e42fcb`
- Base: `origin/main` at `319b8ce9e0eea1766a410e45ac8e1362411ab832`
- Host: Windows x86_64, CPU headless test run, debug profile (`CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0`)

## Summary

- **`crates/elnath_sim/src/inhabitation.rs` (`P71`, `P76`):** Added `SeatKind` (`Human`, `AiResident`, `AiVisitor`) with strict zero-privilege parity (`validate_intent_for_seat`, `SymmetricActionCheck`) verified across all 17 `RegionIntent` variants; bounded pure-integer LOS+AOI semantic perception packet `AgentObservation` deserialized through checked `RawAgentObservation` (`#[serde(try_from = "RawAgentObservation")]`, `#[serde(deny_unknown_fields)]`, bounded sequence deserializers, `validate()` enforced during decode so invalid schema versions and negative AOI radii fail immediately, zero-dependency exact Postcard v1.x wire encoder proving `<= 2_048 B` even at worst-case cardinality and max varint widths, deterministic BLAKE3 digest); exact widening `u128` `abs_diff` squared-distance reach checks (`distance_sq_mm`, `within_reach_mm`) and authoritative `Simulation::check` gating for `Greet`/`Help` legal intents (eliminating floored-distance mismatch at `[2000, 1, 0]`); and Bonabeau integer adaptive division of labor (`TaskThresholds` / `DivisionOfLabor`, exact `208 B <= 208 B` via SoA layout, zero floats, zero heap allocations verified via `heap::allocated` in `step()`).
- **`crates/elnath_sim/src/decisions.rs` (`P86`):** Extended offline decisions with `PolicyVerdict` and v1/v2 `DecisionTapeRecord` (`schema_version`, `seat_kind`, `observation_digest: [u8; 32]` + 64-char hex serde, `policy_verdict`) decoded through `RawDecisionTapeRecord` (`#[serde(try_from = "RawDecisionTapeRecord")]`) so legacy v1 records (`schema_version == 1` or omitted) retain backward-compatible defaults while v2 records require explicit `seat_kind`, `observation_digest`, and `policy_verdict` during decode and unsupported schema versions are rejected; replaced `HashMap`/`HashSet` lookup tables in `NpcReplay` with deterministic `BTreeMap`/`BTreeSet`.
- **`crates/elnath_client/src/npc_llm.rs` & `tools/npc_llm_replay.py` (`P86`, `MECHANICS_LOCK.md §3`):** Added constrained `NpcTurnPayload` + `TurnIntentKind` requiring explicit `cited_fact_ids` (no `#[serde(default)]`) with numeric fact-ID domain `0..=MAX_TURN_FACT_ID` (`9_999_999_999_999_999_999`, `10^19 - 1`) aligned identically across Draft 2020-12 JSON Schema (`minimum: 0`, `maximum: MAX_TURN_FACT_ID`), 19-digit llama.cpp GBNF (`uint ::= "0" | [1-9] [0-9]{0,18}`), and Rust deserialization/verification; Spotlighting delimiters (`spotlight_untrusted_text`, `build_spotlighted_prompt`); deterministic legal-intent whitelist + CaMeL verifier (`verify_npc_turn_payload` with duplicate-key rejection, delimiter-escape checks, prompt-injection detection, and CaMeL proposal-target taint checks, zero panics/unwraps); v1+v2 `DecisionTapeRecord` support in Rust and `tools/npc_llm_replay.py` with `isinstance(..., str)` guards before set membership (no `TypeError` on list/dict JSON values) and `\A[0-9a-f]{64}\Z` + `fullmatch()` digest validation rejecting trailing newlines; and bounded file reads in `DecisionTape::read_jsonl_file`.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_sim -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib inhabitation -- --test-threads=4` | 7 | 0 | 0 |
| `cargo test --locked -p elnath_sim --lib decisions -- --test-threads=4` | 2 | 0 | 0 |
| `cargo test --locked -p elnath_sim --test npc_replay -- --test-threads=4` | 11 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client npc_llm -- --test-threads=4` | 15 | 0 | 0 |
| `python -I -B -m py_compile tools/npc_llm_replay.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/npc_llm_replay.py --self-check` | pass (exit 0, 3 records, 3 hashes verified) | 0 | 0 |
| `python -I -B tools/test_npc_llm_replay.py` | 14 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py crates/elnath_sim/src/inhabitation.rs crates/elnath_sim/src/decisions.rs crates/elnath_client/src/npc_llm.rs` | pass (exit 0, 0 findings across 3 owned runtime files) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0, 0 new findings; 176 total) | 0 | 0 |

## Callers checked

- `crates/elnath_sim/src/routine.rs` and `crates/elnath_sim/tests/npc_replay.rs`: verified all 11 offline replay integration tests pass unchanged against `decisions.rs` (`NpcDecisionRecord`, `NpcDecisionLog`, `NpcReplay`, `NpcDecisionSource`).
- `crates/elnath_sim/src/simulation/check.rs`: exercised via `validate_intent_for_seat` across all 17 `RegionIntent` variants and via `AgentObservation::from_simulation` LOS/AOI queries including exact `[2000, 1, 0]` vs `[2000, 0, 0]` reach parity.
- `crates/elnath_client/src/npc_llm.rs`: consumes `elnath_sim::inhabitation::SeatKind`, `elnath_sim::inhabitation::encode_hex_32`, and `elnath_sim::PolicyVerdict` across v1/v2 `DecisionTapeRecord` and `TurnCapabilityPolicy`; all 15 `npc_llm` unit tests pass.
- `tools/test_npc_llm_replay.py`: verified all 14 Python unit tests pass against the hardened v1+v2 `tools/npc_llm_replay.py`.

## Limitations

- Headless CPU verification only; no GPU render run or human playtest was executed for this library/tooling slice.
- `inhabitation.rs`, `NpcTurnPayload`, and v2 `DecisionTapeRecord` provenance are currently exercised through unit/integration tests and the offline Python verifier; live runtime wiring into `Simulation::step`, `elnath_net` seat tokens, and a live local `llama-server` remains scheduled for subsequent integration slices.
- Shared documentation indexes (`docs/ARCHITECTURE_MAP.md`, `docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were intentionally untouched per disjoint parallel-slice ownership and will be updated at wave rollup.
