# Tools Slice T7: architecture detail linter, hotpath linter, and architecture map generator hardening

- Date: 2027-01-02 JST
- Tested commit: `7c69462ea53ca687f74dc45cafc0f9ebc36834c8`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11 x86_64, Python 3.14.7 (pure Python and regenerated architecture map only; no Cargo build, Vulkan GPU run, Blender run, or human playtest)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_lint_architecture_detail.py" -v` | 19 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_lint_hotpaths.py" -v` | 25 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py" -v` | 18 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py --json` | pass (exit 0; 202 runtime files scanned, 23 test-only skipped, 236 findings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current, 2,414,145 bytes) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`tools/lint_architecture_detail.py` (`tools/test_lint_architecture_detail.py`):**
  - Enforces a cumulative `max_bytes` expanded-byte cap across all decoded accessors (including aliased `bufferView`-backed, implicit-zero, and sparse accessors) so `accessor_cache` memory stays strictly bounded by `max_bytes`, uses `bytes(needed_bytes)` instead of a Python list multiply, rejects non-zero `byteOffset` without `bufferView`, and caches decoded accessors per `(accessor_index, expected_type)` inside `lint_file` without double-charging cache hits.
  - Enforces the glTF 2.0 single-parent node tree rule across `nodes[*].children` (blocking exponential DAG fan-out), detects cycles across the full node forest, rejects duplicate or non-root scene nodes, traverses the scene graph with an explicit iterative stack (handling 1,501+ deep chains without `RecursionError`), and bounds total scene node visits (`MAX_SCENE_NODE_VISITS = 100_000`).
  - Validates strictly increasing sparse indices in `_apply_sparse` and rejects sparse overrides that would hide `NaN`/`Inf` floats in the base buffer.
  - Rejects embedded NUL bytes (`%00` / `\x00`) and invalid external buffer URIs as `ContainerError` instead of raising uncaught `ValueError`/`OSError`.
  - Validates `pbrMetallicRoughness.baseColorFactor` (4 finite numbers in `[0.0, 1.0]`) and `material.emissiveFactor` (3 finite numbers in `[0.0, 1.0]`) in `_check_materials`.
- **`tools/lint_hotpaths.py` (`tools/test_lint_hotpaths.py`):**
  - Adds runtime panic rules `hotpath.unwrap_unchecked`, `hotpath.unwrap_err`, and `hotpath.panic_macro` (`panic!`, `todo!`, `unimplemented!`, `unreachable!`, including `std::`/`core::` prefixes) in `RUNTIME_PANIC_CRATES`.
  - Broadens `HASHMAP_RE` and HashSet patterns to cover `bevy::utils::HashMap`, `bevy::platform::collections::HashMap`, `hashbrown::HashMap`, `ahash::AHashMap`, `fxhash::FxHashMap`, `rustc_hash::FxHashMap`, and corresponding `HashSet`/`AHashSet`/`FxHashSet` types.
  - Extends `FS_USE_IMPORT_RE` to capture out-of-braces aliases (`use std::fs::read as read_file;`, `use fs::read_to_string as load_text;`) while ignoring `as _`.
  - Hardens `_has_bounded_take_call` and `_is_unbounded_take_arg` to reject unbounded limits (`u64::MAX`, `u64 :: MAX`, `usize::MAX`, `u128::MAX`, `max_value()`, `>= 0xFFFF_FFFF_FFFF_FFFF` including typed integer suffixes, casts, and trailing commas, and empty args) and restricts `.take(...)` recognition to the receiver chain (supporting `.by_ref()`, `BufReader::new(...)`, and grouping parens while rejecting unrelated `.take(...)` calls inside arguments or sibling expressions).
  - Skips symlinks and symlinked ancestor directories in `discover_rust_files` across both default workspace discovery and explicit file/directory paths.
- **`tools/generate_architecture_map.py` (`tools/test_architecture_map.py`, `docs/ARCHITECTURE_MAP.md`):**
  - Preserves leading `..` segments in `normalize_posix` instead of popping an earlier `..`.
  - Strips reference, lifetime, `mut`, and pointer prefixes (`&mut`, `&'a mut`, `&'a`, `*const`, `*mut`) before extracting the `impl` owner type name, and adds `into_iter` to `AMBIGUOUS_METHODS` so `x.into_iter()` is not misattributed to `elnath_net::Frames::into_iter`.
  - Guards `CARGO_BIN_EXE_`, `include_str!`/`include_bytes!`, macro `concat!` includes/invocations, and `SERDE_FN_RE` matches against `sf.clean` so comments and docstrings cannot create phantom edges or callers.
  - Replaces substring `"cfg(test)"` checks with `has_cfg_test_attr` so `#[cfg(all(..., test, ...))]` modules and functions are test-scoped while `#[cfg(not(test))]` and `#[cfg(all(not(test), ...))]` remain production-scoped.
  - Validates the workspace manifest, member manifests, and all ancestor directories from workspace root to `crate_dir` and `.rs` files for symlinks before reading in `load_workspace`, and writes `docs/ARCHITECTURE_MAP.md` atomically via same-directory temporary file + `os.replace` with `BaseException` cleanup.
  - Regenerated `docs/ARCHITECTURE_MAP.md` (SHA-256 `908edc51b3a659b91350628b682a1f076f4f7badbf0de96c7c0af78099423d34`, 2,414,145 bytes), fixing `PostcardSerializer`/`Frames` impl owners and removing 5 doc-comment phantom serde callers.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard library only; hardens the three canonical `tools/` scripts with zero new dependencies.
- **Performance Pass:** Runtime Rust/GPU budgets N/A (pure Python and generated map only; zero Rust/Cargo edits). Eliminates OOM on implicit-zero and aliased `bufferView` glTF accessors, eliminates $O(2^n)$ exponential DAG traversal and recursion-limit crashes on deep single-parent chains, avoids 8x Python list overhead on zero-filled accessors, and caches decoded accessors per `(accessor_index, expected_type)` within `max_bytes`.
- **Good Coding Practices Pass:** Strict input bounds and ancestor-aware symlink guards across all three tools, atomic map replacement via `os.replace`, 20 new regression tests covering every original and R1 review finding (62/62 passing across the three T7 suites), clean `git diff --check`, and green privacy/provenance/map checks.

## Callers checked

- `.github/workflows/ci.yml`: invokes `python3 -I -B tools/generate_architecture_map.py --check`, `tools/audit_privacy.py`, `tools/audit_provenance.py`, and `unittest` discovery over `tools/test_*.py` — all T7 suites and audits verified above.
- `tools/rollup_merge.json`: configures `tools/generate_architecture_map.py` and `--check` — verified directly via regenerate + `--check` above.
- `tools/lint_architecture_detail.py`: also smoke-checked against `assets/avatars/traveler.vrm` (clean container decode, expected existing geometry findings only).
- `tools/lint_hotpaths.py`: verified against all 202 runtime Rust files in `crates/*/src` via `--json` (exit 0, 236 findings including 17 newly surfaced `hotpath.panic_macro` sites; `io.unbounded_fs_read` stayed at 1 with zero false positives on bounded `.take(...)` readers).

## Limitations

- Pure Python slice; no Cargo build, `cargo test`, `cargo clippy`, Vulkan GPU run, Blender run, or human playtest was executed.
- Shared index documents (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were left untouched to maintain strict disjoint file ownership for parallel wave rollup.
