# Gate 0A verification · 2026-12-25 JST

Tested code and indexes at `9203ac0c6ee05d7fe7bde8ba418a3832e417f683` against base `c668f6954f75fb450709491ff0f7ab6b289ca469`. This evidence is a separate documentation commit.

## Results

| Command | Exit | Result |
|---|---:|---|
| `cargo fmt --all -- --check` | 0 | No output |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | 0 warnings, 11.24 s |
| `cargo test --workspace -- --test-threads=4` | 0 | 75 result summaries, 1,200 passed, 0 failed, 50 ignored, 0 measured, 0 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | Architecture map is current |
| `python -I -B tools/audit_provenance.py --check` | 2 | `audit_provenance.py: error: unrecognized arguments: --check` |
| `python -I -B tools/audit_provenance.py` | 0 | Graph checked, 884 crates, 42 assets, 39 distinct SPDX expressions, 0 errors |
| `python -I -B tools/lint_hotpaths.py` | 0 | 131 runtime files, 11 test-only files skipped, 180 findings |
| `python -I -B tools/audit_save_compat.py --check-repo` | 0 | 0 errors, checkpoint schema 5, atlas schema 1, protocol 9 |
| `git diff HEAD^ HEAD --check` | 0 | No output on the tested commit |

Cargo used four build jobs. The RAM guard stopped two earlier builds with debug symbols. Test builds then used `CARGO_PROFILE_TEST_DEBUG=0` and `CARGO_INCREMENTAL=0` with debug assertions enabled. A two-job no-run build prepared dependencies. The first client run exposed a stale source path in the translation test. The final run includes the corrected paths and all original assertions.

## Behavior and coverage

- The simulation library passed 135 unit tests with 2 ignored. All 7 `action_fsm::tests` passed, including the allocation check using the simulation test allocator. All 31 tests under `simulation::tests` passed.
- The client passed 620 unit tests with 6 ignored. All 15 `practice::tests` passed, including the old-rules comparison over 24 seeds × 5,000 ticks and the live-input replay check. The translation test reads refusal strings from `simulation/check.rs` and `simulation/state.rs`.
- `simulation_preserves_legacy_bytes_and_persists_memory_and_order_book` passed. The split retains the state field order, checkpoint and digest code, and atlas encoding. The client still owns the bout. No combat intent, save field or encounter was added. Sanctuary and consent rules are design only.
- The base scan had 180 findings. Comparing the multiset of rule messages and trimmed source lines found no additions or removals. A file-based baseline reports three increases and three decreases because two HashMap findings moved to `state.rs` and one expect finding moved to `persist.rs`. Totals remain 17 float, 6 HashMap, 40 expect, 115 unwrap and 2 unbounded file reads.
- Ignored tests, dedicated GPU checks and a human playtest were not run. The provenance script accepts an optional metadata file and performs its audit by default.

## Raw log SHA-256

| Output | SHA-256 |
|---|---|
| Clippy | `b6b462fbb7fcb881fd09e0a016e1632e6fb59aa6000cb91634b4617521588177` |
| Workspace tests | `a0cd8e1b6c9913b57dc6e656eb44dbf061f5f7ce0adefaed1beac6f52651ac45` |
| Architecture | `c4c08882cb83ddc14d4b636f09e932f26da82a8944521ca152f89a0770ba8a9e` |
| Provenance flag error | `edca3b21df0ab5d0630fa643af256315d3815620abdbd37309496afba6d99416` |
| Provenance | `03a043fc6f10a14d7bc7aca189f8ef91f0f4049067f0d817f455fca4a9f6ff22` |
| Hot paths | `e8fe048223e2ae8ffc9f394b8cfa4c2efa1dc2761447584c116cd4d0d8602016` |
| Save compatibility | `ca6ece14126a5e1bc5d4447d9fd92ed68aed886a6240cff6e483c794a52a9615` |
