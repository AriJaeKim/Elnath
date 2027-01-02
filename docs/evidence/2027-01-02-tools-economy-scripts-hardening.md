# Offline economy simulation and report scripts hardening

- Date: 2027-01-02 JST
- Tested commit: 2ad8253a5f522b2edb10a11f8ef371fca3fe3241
- Base: origin/main at 43d74cb8f69c2a97ca1121327b23b94ceb37e85f
- Host: Windows 11 (`10.0.26300`), Python 3.14.7. Pure Python stdlib slice; no Rust build and no GPU run.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_economy_report.py" -v` | 11 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_economy_option_b.py" -v` | 17 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_economy_sim.py" -v` | 27 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_economy_audit.py" -v` | 7 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check 43d74cb8f69c2a97ca1121327b23b94ceb37e85f..HEAD` | pass, exit 0 | 0 | 0 |

## Scope verified

- `tools/economy_sim.py`:
  - Added validated keyword-only `supply_cap: int = MAX_SUPPLIES` to `find_flags` (`largest_store >= supply_cap`), preserving default `MAX_SUPPLIES` behavior while letting policy tools share one flag helper without duplication.
  - Added shared `validate_export_path` and `write_text_export` helpers that reject symlinks and Windows NTFS symlink/junction reparse points (without false-positiving on cloud placeholder reparse tags) on both target paths and the nearest existing ancestor directory, pre-validate all requested exports before writing any, and write UTF-8 LF outputs atomically via a same-directory temporary file (`os.fsync` + `os.replace` when overwriting, `os.link` with `open("x")` fallback when creating exclusively, and `finally:` temp cleanup on `BaseException`).
- `tools/economy_report.py`:
  - Added `find_flags_policy(row, config, policy)` delegating to `eco.find_flags(row, config, supply_cap=policy.store_cap_raw)` and wired `policy_snapshot` to use it so capped policies (such as `cap_32_overflow`) raise `SUPPLY_CAP_REACHED` when `largest_store` reaches `policy.store_cap_raw`.
  - Clearly marked `economy_report.py` (module docstring and rendered Markdown) as the historical M3 pre-sink (`sinks=False`) sensitivity study, added validated mutually exclusive integer `daily_spoilage_bps` support on `Policy`, defined `IMPLEMENTED_POLICY` (`cap_64_spoilage_1250bps_tax_1`) matching live Rust / `economy_sim.py` (`sinks=True`) integer basis-point rules bit-for-bit, and exposed opt-in `--include-implemented` (`run_study(..., include_implemented=True)`).
  - Replaced direct `"w"`/`"x"` opens in `main()` with `eco.validate_export_path` and `eco.write_text_export(..., overwrite=args.overwrite, create_parents=True)` so `--overwrite` never truncates existing files on failure and symlinks are refused.
- `tools/economy_option_b.py`:
  - Wrapped `sys.path.insert(0, _TOOLS_DIR)` around `import economy_sim as eco` in a `try: ... finally: sys.path.remove(_TOOLS_DIR)` block so importing `economy_option_b.py` never leaks `tools/` into `sys.path`.
  - Delegated `find_flags_option_b` to `eco.find_flags(..., supply_cap=policy.supply_cap)` and switched CLI export writes to `eco.validate_export_path` / `eco.write_text_export`.
- Regression unit tests added in `tools/test_economy_report.py` (+3 tests, 11 total), `tools/test_economy_option_b.py` (+2 tests, 17 total), and `tools/test_economy_sim.py` (+2 tests and expanded `test_flags`, 27 total), covering `SUPPLY_CAP_REACHED` on `cap_32_overflow` and boundary values, `IMPLEMENTED_POLICY` parity with `economy_sim.simulate(sinks=True)`, `--include-implemented`, `daily_spoilage_bps` validation and mutual exclusion, atomic `--overwrite` failure preservation and temp cleanup, symlink target/ancestor refusal, and isolated-subprocess `sys.path` cleanliness on `economy_option_b.py` import.
- Updated `docs/FEATURE_CATALOG.md` and `docs/SYSTEMS.md`; verified `docs/ARCHITECTURE_MAP.md` unchanged and current.

## Performance & Good Coding Practices pass

- **Performance:** Zero hot-loop regression — `find_flags` runs once per reported horizon snapshot, integer `daily_spoilage_bps` uses one integer multiply and floor-divide per resident-day, and `test_period_cache_does_the_heavy_lifting` remains green (`test_economy_sim.py` completed in 3.75 s).
- **Good coding practices:** Eliminated duplicate flag-evaluation and file-export logic across `economy_sim.py`, `economy_option_b.py`, and `economy_report.py` via shared helpers; strict `type(x) is int` validation on `supply_cap` and `daily_spoilage_bps`; clean `finally:` cleanup on `sys.path` and temporary export files.

## Callers checked

- No runtime callers in `elnath_core`, `elnath_sim`, `elnath_worldgen`, `elnath_net`, or `elnath_client`.
- Cross-tool imports: `tools/economy_report.py` and `tools/economy_option_b.py` both import `tools/economy_sim.py`; all three test suites (`55/55`) plus `tools/test_economy_audit.py` (`7/7`) passed.

## Limitations

- Pure Python stdlib slice: no Cargo build, no Rust test execution, no hidden Vulkan GPU capture run, and no human playtest were run.
- Symlink target/ancestor refusal is verified with mocked `Path.is_symlink` on Windows without elevated symlink privilege.
- Optional `plotly` and `marimo` libraries are not installed in this isolated `-I` environment; those export paths were verified via existing mocked tests in `test_economy_sim.py`.
