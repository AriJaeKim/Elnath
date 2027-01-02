# Release packager, build hygiene, dev loop and rollup merge guards

- Date: 2027-01-02 JST
- Tested commit: `cafaf54145067fba67ecb1ce00d0e04b43d9cd63`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11 x86_64, Python 3 (pure Python and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_package_playtest.py" -v` | 25 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_build_hygiene.py" -v` | 50 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_dev_fast.py" -v` | 22 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_rollup_merge.py" -v` | 26 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 283 base keys, 8 panels / 253 panel keys per locale) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 15 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; protocol 15) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`tools/package_playtest.py` (`tools/test_package_playtest.py`):**
  - Rejects any `--out-dir` inside the repository checkout via both nearest-existing-ancestor `os.path.samefile` checks and `.resolve().is_relative_to(...)`, and rejects Windows extended-length/device (`\\?\`, `\\.\`, `\??\`) and UNC (`\\server\share`) path spellings on `--repo-root` and `--out-dir`.
  - Detects and rejects symlinks and Windows NTFS junctions/reparse points (`FILE_ATTRIBUTE_REPARSE_POINT` / `is_junction()`) on `repo_root`, `--out-dir` (including links targeting a repository ancestor), `stage_dir`, output artifact paths, `assets/` walks, and pre-clean `stage_dir` subtree scans before any `shutil.rmtree`.
  - Rejects supplied `--client-bin` or `--server-bin` binaries that coincide with any output artifact (`stage_dir`, `.zip`, `SHA256SUMS.txt`, `release_manifest.json`, including hardlinks and `stage_dir` containment via `os.path.samefile`) BEFORE `--force-clean` unlinks or removes existing outputs.
  - Refuses deleting or overwriting a pre-existing `stage_dir` or release artifact unless `--force-clean` (`force_clean=True`) is explicitly passed, and widens partial-output cleanup on failure to `BaseException` (covering `KeyboardInterrupt`) before re-raising.
  - Shares `TEXT_CRLF_SUFFIXES` directly from `tools/audit_provenance.py` (covering `.svg` and `.gltf` in addition to `.md` and `.ftl`), validates optional `PROVENANCE.json` `generator` paths as non-empty regular files inside `repo_root`, and extends forbidden filenames/extensions with `.env`, `.env.*`, `.pem`, `.key`, and `.journal`.
- **`tools/build_hygiene.py`, `docs/DEV_ITERATION.md`, `docs/FEATURE_CATALOG.md`, & `docs/SYSTEMS.md` (`tools/test_build_hygiene.py`):**
  - Invalidates Cargo 1.101+ split-layout `<hash>/run/root-output`, `<hash>/run/stdout`, and `<hash>/fingerprint/` state (in addition to classic `<hash>/output` and `<hash>/root-output`) strictly BEFORE touching `out/`.
  - Documents the Windows `Win32_Process.CommandLine` CWD visibility limitation (and its `LOCK_GRACE_SECONDS`, Cargo lock, `caller_paths()` and NTFS directory-sharing mitigations) plus `clean_cache()`'s `root / "target"` eviction scope vs. `CARGO_TARGET_DIR` lock checks.
- **`tools/dev_fast.py`, `docs/DEV_ITERATION.md`, `docs/FEATURE_CATALOG.md`, & `docs/SYSTEMS.md` (`tools/test_dev_fast.py`):**
  - Switches `detect_linkers()` and `linker_env()` default binary lookup from raw `shutil.which` to `tools/_win_which.py` (`resolve_non_cwd_binary`) without leaking `tools/` into `sys.path`, and preserves the resolved executable path on Windows (`CARGO_TARGET_<TRIPLE>_LINKER` in `linker_env()` and `-C linker=<resolved>` in `linker_flags()`) so paths with spaces work without overriding `RUSTFLAGS` or falling back to CWD-shadowable bare names.
  - Triggers post-build `build_hygiene` automatically only when Cargo exits `0` (adding opt-in `--hygiene-on-failure` when post-failure cleanup is explicitly wanted), and syncs `docs/FEATURE_CATALOG.md` and `docs/SYSTEMS.md`.
- **`tools/rollup_merge.py` & `tools/rollup_merge.json` (`tools/test_rollup_merge.py`):**
  - Applies `clean_git_env()` consistently across `open_repo()`, `Repo.try_git()`, `run_configured()`, and `dry_run()` (before applying intentional dry-run `GIT_*` overrides) so repository resolution, index snapshots, and configured generators always operate on the exact same Git repository and index even when `GIT_INDEX_FILE`, `GIT_DIR`, or `GIT_WORK_TREE` is polluted.
  - Adds `tools/audit_locales.py` (covering all 18 base and panel `.ftl` files), `tools/audit_privacy.py`, `tools/audit_shaders.py --strict`, and `tools/audit_save_compat.py --check-repo` to `rollup_merge.json` `post_checks`.
  - Rejects duplicate JSON keys and non-standard JSON constants (`NaN`, `Infinity`) in `load_config()`, and detects staged stray index mutations (`ls-files --stage` and `diff --cached`) inside `regenerate()` during both conflict resolution and post-merge refreshes.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard-library updates to the locked canonical developer tools (`package_playtest.py`, `build_hygiene.py`, `dev_fast.py`, `rollup_merge.py`, `rollup_merge.json`), reusing shared workspace helpers (`tools/_win_which.py` and `tools/audit_provenance.py`). Zero new dependencies.
- **Performance Pass:** Runtime 60 Hz CPU tick and 1080p GPU frame-time budgets are `N/A` (pure offline Python developer tooling and documentation; zero Rust, shader, asset or `Cargo.lock` changes, and simulation replay digests are untouched).
- **Good Coding Practices Pass:** Reuses `_win_which.resolve_non_cwd_binary` and `audit_provenance.TEXT_CRLF_SUFFIXES` without duplicating suffix lists or Windows `PATH` logic, validates untrusted filesystem/JSON/Git-env inputs fail-closed against symlinks, NTFS reparse points, extended/UNC path spellings, artifact overlaps, and `GIT_*` pollution, passes all 123 targeted unit tests across the four suites, and passes `generate_architecture_map.py --check`, `audit_privacy.py`, `audit_provenance.py`, and `git diff --check`.

## Callers checked

- `.github/workflows/ci.yml` (`python-tools` job): runs `python -I -B -m unittest discover -s tools` across `test_package_playtest.py` (25), `test_build_hygiene.py` (50), `test_dev_fast.py` (22), and `test_rollup_merge.py` (26), plus `audit_privacy.py`, `audit_provenance.py`, and `generate_architecture_map.py --check` — all exercised and passed on `cafaf54145067fba67ecb1ce00d0e04b43d9cd63`.
- `tools/dev_fast.py` → `tools/build_hygiene.py` (`trigger_post_build`) and `tools/_win_which.py` (`resolve_non_cwd_binary`): exercised in `tools/test_dev_fast.py` (including non-zero Cargo exit skip, `--hygiene-on-failure`, CWD shadow binary rejection, and resolved Windows linker path propagation).
- `tools/package_playtest.py` → `tools/audit_provenance.py` (`TEXT_CRLF_SUFFIXES`): exercised in `tools/test_package_playtest.py` (including CRLF `.svg`/`.gltf`/`.ftl`/`.md` normalization, input/artifact overlap rejection before `--force-clean`, `\\?\`/UNC/`samefile` `--out-dir` containment, and real-repository packaging smoke test).
- `tools/rollup_merge.py` → `tools/rollup_merge.json` `post_checks` (`audit_provenance.py`, `audit_locales.py`, `audit_privacy.py`, `audit_shaders.py`, `audit_save_compat.py`, `generate_architecture_map.py`): verified via `test_committed_config_names_real_files`, polluted `GIT_INDEX_FILE`/`GIT_DIR`/`GIT_WORK_TREE` regression tests, and direct execution of every configured auditor on `cafaf54145067fba67ecb1ce00d0e04b43d9cd63`.

## Limitations

- Pure Python and documentation slice; no `cargo build`, `cargo test`, `cargo clippy`, hidden Vulkan GPU capture, packaged binary smoke test, or human playtest was run.
- `test_package_playtest.py` exercises `package_playtest.py` against both synthetic fixtures and the real repository `assets/` tree using synthetic placeholder client/server executables rather than compiled release binaries.
- Windows `build_hygiene.py` process-activity detection continues to inspect `Win32_Process.CommandLine` (not per-process working directories), relying on `caller_paths()`, the 60-second Cargo lock grace window, held Cargo locks, and OS directory-in-use locks.
