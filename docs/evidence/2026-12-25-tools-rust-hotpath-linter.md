# Rust hot-path and safety static linter

- Date: 2026-12-25 JST
- Tested commit: 370060cc087937c6078dafe4737d79d0e44603b2
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_lint_hotpaths.py" -v` | 18 | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass, exit 0 (118 runtime files scanned, 10 test-only files skipped, 165 findings) | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Blind-review fixes (commit `370060cc087937c6078dafe4737d79d0e44603b2`)

- Stopped angle-bracket generic counting after top-level `=` and disabled angle counting for `if`, `while`, `match`, and `for` in `_scan_attributed_item_end`, preventing `<`/`<<` in `#[cfg(test)]` items from blanking subsequent runtime code.
- Scoped inner `#![cfg(test)]` attributes inside inline modules/blocks to blank only their immediately enclosing `{ ... }` block (and discover nested outline test modules) instead of skipping the whole file.
- Restricted out-of-line `mod <name>;` resolution in non-root files (`feature.rs`) to `<stem>/<name>.rs` and `<stem>/<name>/mod.rs` without falling back to sibling `<parent>/<name>.rs` (sibling resolution remains for `lib.rs`, `main.rs`, and `mod.rs`).
- Scoped bounded `.take(<arg>)` reader bindings in `_check_unbounded_reads` to lexical `{ ... }` blocks with shadowing support, and required a non-empty argument inside `.take(...)` so 0-arg `Option::take()` is not treated as `std::io::Read::take`.
- Rejected same-path `--baseline` and `--write-baseline` before writing, and read `--baseline` before writing `--write-baseline` when paths differ.

## Repository lint inventory

`python -I -B tools/lint_hotpaths.py` at commit `370060cc087937c6078dafe4737d79d0e44603b2`:

| Rule | Severity | Count |
|---|---|---:|
| `hotpath.unwrap` | error | 109 |
| `hotpath.expect` | error | 31 |
| `determinism.float_in_sim_state` | warning | 17 |
| `determinism.hashmap` | error | 6 |
| `io.unbounded_fs_read` | error | 2 |
| `determinism.hashset_iter` | error | 0 |
| `determinism.system_time` | error | 0 |
| `determinism.instant_now` | error | 0 |

By crate: `elnath_client=102`, `elnath_sim=30`, `elnath_net=17`, `elnath_core=15`, `elnath_worldgen=1` (`total=165`, `error=148`, `warning=17`).

## Callers checked

None in the game binaries. `tools/lint_hotpaths.py` is a standalone developer and CI command. `tools/test_lint_hotpaths.py` follows the `tools/test_*.py` unittest discovery convention.

## Limitations

- Lexical and regular-expression analysis over Rust source rather than `rustc` macro expansion or type resolution. Macro-generated panics/IO/maps, type aliases for `HashMap`/`HashSet`/`f32`/`f64`, or renamed `fs` imports are not expanded.
- Existing 165 findings across `crates/*/src` are reported as current inventory; no `.rs` files or existing `tools/*.py` files were modified, and no repository baseline file was committed in this slice.
- Verified on Windows 11 with Python 3.14.7 only. No Rust build, no GPU run, and no human playtest apply.
