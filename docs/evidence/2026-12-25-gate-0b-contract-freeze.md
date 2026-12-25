# Gate 0B verification · 2026-12-25 JST

Tested code and indexes at `681ef384cf35d4836b2470154b689bd221e01f3d` against Gate 0A base `52b78ec78ff86e83ed70e8da4d07565ca8bd0f27`. This evidence is a separate documentation commit.

## Results

| Command | Exit | Result |
|---|---:|---|
| `cargo fmt --all -- --check` | 0 | No output, 2.12 s |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 0 | 0 warnings, 16.51 s |
| `cargo test --locked --workspace -- --test-threads=4` | 0 | 75 result summaries, 1,219 passed, 0 failed, 50 ignored, 0 measured, 0 filtered out, 1,551.73 s |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | Architecture map is current, 12.71 s |
| `python -I -B tools/audit_save_compat.py` | 0 | 0 errors, Protocol 10 (`0x454C4E415448000A`), checkpoint schema 5, atlas schema 1, 1.13 s |
| `python -I -B tools/audit_save_compat.py --check-repo --save-json crates/elnath_sim/tests/fixtures/248fc13-region.json --save-json crates/elnath_sim/tests/fixtures/248fc13-atlas.json` | 0 | 0 errors across repo and both legacy `248fc13` fixtures, 1.18 s |
| `python -I -B -m unittest discover -s tools -p test_audit_save_compat.py` | 0 | 14 passed, 7.19 s |
| `python -I -B tools/audit_provenance.py` | 0 | Graph checked, 896 crates (+12 for `proptest =1.12.0` dev-dep), 42 assets, 39 distinct SPDX expressions, 0 errors, 3.38 s |
| `python -I -B tools/lint_hotpaths.py` | 0 | 132 runtime files, 11 test-only files skipped, 179 findings (down from 180 baseline; 0 new findings), 4.93 s |

Cargo ran with `CARGO_BUILD_JOBS=4`, `CARGO_INCREMENTAL=0`, and `CARGO_PROFILE_TEST_DEBUG=0` on Windows 11 (CPU-only; debug assertions enabled).

## Behavior and coverage

- **Pinned `proptest` dev-dependency:** `proptest = "=1.12.0"` pinned in workspace `Cargo.toml` and wired as a `[dev-dependencies]` entry in `elnath_core` and `elnath_sim`. `Cargo.lock` added 12 packages only without bumping any existing lock pins; `audit_provenance.py` passed across all 896 crates with 0 new SPDX expressions.
- **Runtime registry & `rules_digest` (`elnath_core::registry`):** `elnath_core` unit suite passed 41 tests (0 ignored), including 6 `registry::tests` (2 `proptest!`) verifying the 4 core disciplines (`Foraging`, `Smithing`, `Alchemy`, `Combat`), 1 data-only extension proof (`Hairstyling`), 2 starter Tier-1 classes (`Vanguard`, `Artisan`), 1 Tier-2 class (`Bladesmith`), 4 recipes, 7 skill primitives, canonical infallible BLAKE3 `rules_digest`, JSON round-tripping, and rejection of broken references, cycles, and duplicate keys.
- **Bounded `Disciplines` & `Item` purity/stamp:** Legacy `Skills` (`Copy`, `[u32; 6]`) is untouched. `Disciplines` rejects duplicate, zero-ID, zero-XP, over-capacity, and unknown entries. `Item` adds `purity: u8` (`0..=100`) and optional versioned `CraftStamp` (`CRAFT_STAMP_VERSION = 1`) validated by `Item::valid_with_rules`; raw items retain `provenance: None` and forbid `craft_stamp`. Both omit default/empty fields ONLY when `s.is_human_readable()` is true and always serialize every field in positional `postcard` binary messages (`owner_prefix_without_the_help_trailer_works_in_both_directions` and `message_bytes_are_pinned`).
- **Stamina accounting & one-shot intents (`elnath_sim`):** `elnath_sim` library passed 140 tests (2 ignored), including `failed_and_cancelled_crafts_never_underflow_or_leak_stamina`, `proptest_crafter_stamina_accounting_never_leaks_or_underflows`, `gate_0b_one_shot_intents_classify_validate_and_return_not_yet_implemented`, and `checkpoint_pins_rules_digest_and_rejects_mismatched_rulesets`. `session` passed 11 tests including `session_journal_rejects_mismatched_rules_digest_and_omits_default`. `pre_market_checkpoints_keep_numeric_actor_stamps_and_exact_bytes` verified byte-identical restore and re-save of both `248fc13-region.json` and `248fc13-atlas.json`.
- **Protocol 10 (`elnath_net`):** `elnath_net` library passed 84 tests (1 ignored), including `handshake_user_data_carries_rules_digest_and_rejects_zero_digest`, `mismatched_rules_digest_in_handshake_is_refused_before_seating`, and `one_shot_intents_clamp_held_ticks_to_one_and_reject_stubbed_cleanly`. `bridge_state` verified UDP rejection of Protocol 9 tokens before admission and Protocol 10 `Refusal::RulesDigestMismatch` before seating. `net_perf` passed 4 tests (1 ignored) with updated Protocol 10 wire pins while preserving exact byte parity on the generated Atlas save (3,980 B) and seat numbers file (464 B).
- **Hot-path linter & exclusions:** Total findings dropped from 180 to 179 (17 float, 6 HashMap, 39 expect, 115 unwrap, 2 unbounded file reads) after removing an `.expect()` in `Crafter::exert`. Ignored tests (50 across GPU/Vulkan QA, live PostgreSQL, timing profiles, long soaks, audio device), dedicated GPU runs, and a human playtest were not run.

## Raw log SHA-256

| Output | SHA-256 |
|---|---|
| Format check | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` |
| Clippy | `8222643b88b0a96c8b68d9fba615688e5e0471f06e6ab1ae96a5b9ee928cf8af` |
| Workspace tests | `3090ad05965075ed68670388e821c9f37337cdd2aca95c7c3be50a8c884ee519` |
| Architecture map check | `7afa2165e115992ec805df5d9765bdef2ca270bba052617ee7f5b3a2401ba8ef` |
| Save compatibility (repo) | `aa61422211d464b74ef3e4689ed005a367e8c204410f4982bdfbd482989ef0b8` |
| Save compatibility (248fc13 fixtures) | `4daae3a990bf036761b7c5e86e4d162da9bed279039e41b0115cfd99539f4a3a` |
| Save compatibility unit tests | `320d54f947ed1b65f6a7baa598a57121aca2f6d15ff3becb055e47c20e89dba` |
| Provenance | `8cb89523550348d9304d674b8ce042ea9271ebb654fe59c5a66d7d9ec967d9d4` |
| Hot paths | `9b3917c7c79baaa90a078a7ba90d20aa66970511e8494b6c6cdd1e62c08733a3` |
