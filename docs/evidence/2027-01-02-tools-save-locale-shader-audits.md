# Harden save, locale, shader, and NPC LLM replay auditors

- Date: 2027-01-02 JST
- Tested commit: `e8876407adfa9e5f99d0e4c9bc15cebd8bf6372d`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11 x86_64, Python 3 (pure Python and docs only; no Cargo build/test, GPU, or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_audit_save_compat.py" -v` | 22 | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; protocol 15 `0x454C4E415448000F`, schemas verified) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py" -v` | 27 | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 283 base keys, 47 `help-*`, 8 panels / 253 panel keys per locale) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_shaders.py" -v` | 38 | 0 | 0 |
| `python -I -B tools/audit_shaders.py --self-test` | pass (exit 0; 15 repo shaders) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 15 shaders, 4,718 LOC, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_npc_llm_replay.py" -v` | 19 | 0 | 0 |
| `python -I -B tools/npc_llm_replay.py --self-check` | pass (exit 0; 3 records, 3 context hashes verified) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`tools/audit_save_compat.py` (`tools/test_audit_save_compat.py`):**
  - Replaced the ad-hoc `strip_rust_comments` and `strip_cfg_test_blocks` scanners with the shared Rust comment/literal/raw-string lexer and `#[cfg(test)]` / `#![cfg(test)]` / `#[test]` span stripper from `tools/lint_hotpaths.py` (`r#"..."#`, `br#"..."#`, `cr#"..."#`, escaped char literals `'\''`/`'\{'`/`'\}'`, nested block comments, and out-of-line `#[cfg(test)] mod ...;` files).
  - Hardened `PROTOCOL_ID` validation to reject non-`u64` types, both `static PROTOCOL_ID` and `static mut PROTOCOL_ID` declarations (even when the value or `elnath_net::PROTOCOL_ID` expression matches, as well as duplicate `static mut PROTOCOL_ID` definitions in `elnath_net`), whitespace variations, and integer-suffixed conflicting literals (`0x454C_4E41_5448_...u64`) while allowing valid `const PROTOCOL_ID: u64 = elnath_net::PROTOCOL_ID;` re-aliases.
  - Rejected symlinks across `read_text_checked`, recursive crate `.rs` file discovery, `resolve_live_schemas`, and `audit_save_file`, and set `allow_abbrev=False` on CLI argument parsing.
- **`tools/audit_locales.py` (`tools/test_audit_locales.py`):**
  - Parsed indented `.attr = value` Fluent attributes as addressable `msg.attr` entries (matching `tools/rollup_merge.py` key semantics), validating duplicate attributes, empty attribute values, attribute-only messages vs. dropped parent values, and `{ $var }` placeholder parity per attribute.
  - Tracked `has_bom` and `utf8_decoded` separately from `utf8_valid` so UTF-8 BOM errors no longer skip missing-key, extra-key, or placeholder parity checks on otherwise decodable UTF-8 files.
  - Switched locale discovery from `glob("*.ftl")` to case-insensitive `.ftl` suffix matching over `locales_dir.iterdir()`, reporting symlinks, duplicate locale stems, and unexpected subdirectories outside `panels/`, and set `allow_abbrev=False`.
- **`tools/audit_shaders.py` (`tools/test_audit_shaders.py`):**
  - Extended `MATH_DOMAIN_RE` and `math-domain-hazard` to `inverseSqrt`, `log`, and `log2`, requiring strictly positive (`> 0.0`) inputs via `_is_strictly_pos_expr` (including nonnegative-plus-positive sums, positive products/quotients, early-exit `if cond { return; }` guards restricted strictly to immutable `let`/`const` bindings and formal function parameters, comprehensive mutation invalidation across nested `{}`/`if`/`for`/`while`/`loop` blocks, loop back-edges, `++`/`--`, and `&x` address-taking, and verified in-module helper call-site argument bounds). All 15 repository shaders pass `--strict` with 0 errors and 0 warnings.
  - Extended `check_binding_uniform_consistency` to resolve `alias Name = Target;` declarations (with a cycle guard and expansion caps) and nested-generic runtime-sized arrays (`array<vec4<f32>>`) before checking handle bindings and rejecting non-host-shareable `bool` and `ptr` types on `var<storage>` / `var<uniform>` buffers and nested structs (while continuing to allow `atomic` and runtime-sized `array<T>` in storage buffers).
  - Added symlink refusal/skipping in `discover_shaders` and `_read_shader_checked`, enforced a bounded `MAX_SHADER_BYTES` (`4 MiB`) file-read cap, and set `allow_abbrev=False`.
- **`tools/npc_llm_replay.py` (`tools/test_npc_llm_replay.py`):**
  - Enforced `MAX_TAPE_FILE_BYTES = MAX_TAPE_RECORDS * MAX_TAPE_LINE_BYTES` (`81,920,000` bytes, matching `crates/elnath_client/src/npc_llm.rs`) via bounded `read(limit + 1)` and symlink refusal in `read_utf8_raw`, using neutral synthetic byte fixtures in temporary-file tests so CodeQL `py/clear-text-storage-sensitive-data` has zero PII/sensitive-field taint flow.
  - Added `parse_constant` rejection of `NaN`, `Infinity`, and `-Infinity` (`NonFiniteJsonError`) in `loads_strict_json`, and widened JSON decoding error handling to `(ValueError, OverflowError, RecursionError)` so oversized integers (e.g. 5,000-digit `tick` values exceeding Python's 4,300-digit conversion limit) report `line N: invalid JSON` cleanly instead of crashing with a traceback.
  - Rejected duplicate `(tick, resident_id)` records directly inside `replay_offline`.
  - Added `parser.error()` validation for ignored CLI flag combinations (`--contexts`/`--compare` outside `--validate`, and `--model`/`--timeout-ms`/`--max-bytes` outside `--probe-loopback`) with `allow_abbrev=False`.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard library only; reuses `tools/lint_hotpaths.py` Rust lexical sanitization and matches `tools/rollup_merge.py` Fluent attribute semantics and `crates/elnath_client/src/npc_llm.rs` tape byte limits without adding dependencies.
- **Performance Pass:** Runtime 60 Hz simulation CPU and 1080p GPU budgets are N/A (pure offline Python developer auditors and unit tests; zero Rust, shader, asset, or save-format runtime changes; simulation replay digests unchanged). File reads in `audit_shaders.py` (`4 MiB`) and `npc_llm_replay.py` (`81,920,000 B`) are now strictly bounded via `read(limit + 1)`.
- **Good Coding Practices Pass:** Reuses `lint_hotpaths.py` without `sys.path` leakage, names byte-limit constants (`MAX_SHADER_BYTES`, `MAX_TAPE_FILE_BYTES`), validates untrusted JSON/CLI/filesystem inputs, keeps `docs/ARCHITECTURE_MAP.md` current (`--check`), passes `audit_privacy.py`, `audit_provenance.py`, and `git diff --check`, and adds 18 regression tests (106 total passing tests across the four T6 suites).

## Callers checked

- `.github/workflows/ci.yml`: runs `tools/audit_locales.py`, `tools/audit_shaders.py --strict`, `tools/generate_architecture_map.py --check`, `tools/audit_privacy.py`, `tools/audit_provenance.py`, and `unittest` discovery over `tools/test_*.py` — all exercised on `e8876407adfa9e5f99d0e4c9bc15cebd8bf6372d`.
- Direct CLI and Python APIs of `tools/audit_save_compat.py`, `tools/audit_locales.py`, `tools/audit_shaders.py`, and `tools/npc_llm_replay.py` — exercised via their respective `--check-repo`, `--strict`, `--self-test`, `--self-check`, and `tools/test_*.py` suites (106 passed, 0 failed).

## Limitations

- Pure Python slice: no `cargo test`, `cargo clippy`, Vulkan GPU capture, Blender run, or human playtest was executed.
- Pure Python standard-library `tools/audit_save_compat.py` validates BLAKE3 fields for 64-character lowercase hexadecimal format only; cryptographic BLAKE3 digest verification remains in the Rust workspace crates (`elnath_core`, `elnath_sim`, `elnath_net`).
- Non-elevated Windows environments without `SeCreateSymbolicLinkPrivilege` cannot always create filesystem symlinks; unit tests exercise both `Path.symlink_to` (when permitted, as on Linux CI) and deterministic `Path.is_symlink` mocks so symlink rejection is verified on all hosts.
