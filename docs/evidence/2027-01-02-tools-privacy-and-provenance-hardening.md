# Privacy and provenance auditor hardening

- Date: 2027-01-02 JST
- Tested commit: `c24e4fc6c4c5dcd9e1892dd400f59622d8b76cc2`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11 x86_64, Python 3 (pure Python and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_audit_privacy.py" -v` | 20 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_provenance_audit.py" -v` | 26 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 12 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_rollup_merge.py"` | 22 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_package_playtest.py"` | 19 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | skipped at `726a98b9` (invokes `cargo metadata`; passed 899 crates, 62 assets, 39 SPDX at `b0d81251` with `audit_provenance.py`, `Cargo.lock` and `assets/` unchanged) | 0 | 1 |

## Summary of verified changes

- **`tools/audit_privacy.py` (`tools/test_audit_privacy.py`):**
  - Added `detect_bom_encoding()` covering UTF-16LE, UTF-16BE, UTF-32LE and UTF-32BE BOMs (plus UTF-8 BOM stripping), decoding the 8 KiB prefix with `errors="replace"` before checking for decoded `NUL` characters so valid, odd-length, lone-surrogate and malformed UTF-16LE/BE and UTF-32LE/BE text files (as well as surrogate pairs straddling byte 8,192) are scanned while binary files with leading BOM bytes and decoded `NUL` units still skip.
  - Hardened `audit_repo()` and `read_text_if_not_binary()` to refuse opening or traversing symlinks and Windows reparse points, resolving via `_resolve_within_root()` (`Path.resolve(strict=True)` with `FileNotFoundError` non-strict fallback and `_is_symlink_or_reparse(resolved)` loop guard) so symlink loops on Python <=3.12 and Python 3.13+ report `[symlink-escape]` cleanly without crashing, scanning stored symlink link targets for privacy patterns, and preserving literal backslashes in POSIX `git ls-files` paths so backslash-named files on Linux/CI are neither skipped nor able to spoof allowlists.
  - Removed the blanket `assets/` prefix from `EMAIL_EXEMPT_PREFIXES` so all text files under `assets/` (`.ftl`, `.json`, `.md`, `.svg`, `.gltf`) are scanned for personal email addresses.
  - Moved synthetic test domains (`evil.com`, `db.hunter.example`, `leak.example`) out of global `ALLOWED_EMAIL_DOMAINS` into `TEST_ONLY_EMAIL_DOMAINS`, allowed only inside dedicated `.py`/`.rs` test files or Rust `#[cfg(test)]` / `#[test]` character spans computed via `lint_hotpaths.sanitize_rust`.
  - Scoped the `crates/elnath_client/src/introspect.rs` path exemption (`PATH_CFG_TEST_ALLOWLIST`) strictly to its `#[cfg(test)]` / `#[test]` character spans so production code and comments in `introspect.rs` stay audited.
  - Broadened `personal-pc-hostname` to catch single- and multi-segment `<name>[-_]pc` forms (including optional digit-led instance suffixes `<name>[-_]pc[-_]<digits>`) and `pc[-_]<digits/alnum>` forms using strictly synthetic test fixtures while excluding generic platform/hardware/target-triple/code tokens without ambiguous overlapping alternatives (`x86[-_]64` only, eliminating exponential backtracking on repeated prefixes).
  - Resolved `git` via `tools/_win_which.py` and set `allow_abbrev=False` on CLI argument parsing.
- **`tools/audit_provenance.py` (`tools/test_provenance_audit.py`):**
  - Decoded `git` subprocess output in `run()` with `errors="surrogateescape"` while safely escaping non-UTF-8 asset paths for error reporting and preserving strict UTF-8 validation on `cargo metadata` JSON.
  - Expanded `TEXT_CRLF_SUFFIXES` with `.json`, `.txt`, `.ron` and `.toml` alongside `.md`, `.ftl`, `.svg` and `.gltf`.
  - Expanded `MEDIA` from 26 to 44 extensions (adding `.obj`, `.stl`, `.ply`, `.usdz`, `.usda`, `.usdc`, `.bmp`, `.tif`, `.tiff`, `.avif`, `.ico`, `.webm`, `.mov`, `.m4a`, `.opus`, `.aac`, `.woff`, `.eot`).
  - Resolved `cargo` and `git` executables through `tools/_win_which.py` (`resolve_non_cwd_binary`) while also refusing bare tool hits located directly in the audited repository root, and set `allow_abbrev=False` on CLI argument parsing.
- **Indexes (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`):**
  - Updated the privacy auditor and license/asset provenance descriptions to match the hardened BOM, symlink, allowlist, media-extension and CRLF-normalization behavior. `docs/ARCHITECTURE_MAP.md` was regenerated and verified unchanged (zero Rust edits).

## Mandatory per-slice gates

- **Domain Tool Alignment:** Pure Python standard-library updates to the locked canonical `tools/audit_privacy.py` and `tools/audit_provenance.py` gates, reusing `tools/_win_which.py` and `tools/lint_hotpaths.py` (`sanitize_rust`). Zero new dependencies.
- **Performance Pass:** Runtime Rust tick and 1080p GPU frame budgets are N/A (pure Python and docs slice; zero Rust/shader/asset changes; simulation replay parity unaffected; runtime CPU/GPU measurements `unknown` because no game binary ran). In `audit_privacy.py`, binary files still read at most `8,192` bytes, and `rust_cfg_test_spans()` runs lazily only on `.rs` files that hit `PATH_CFG_TEST_ALLOWLIST` or `TEST_ONLY_EMAIL_DOMAINS`.
- **Good Coding Practices Pass:** Reuses `tools/_win_which.py` and `lint_hotpaths.sanitize_rust` without leaking `tools/` onto `sys.path`, uses named constants (`BINARY_PROBE_BYTES`), refuses symlink/reparse traversal (including symlink loops), preserves POSIX literal-backslash filenames, sets `allow_abbrev=False`, passes 44 targeted auditor tests plus 53 caller/index tests, passes live `audit_privacy.py`, passes `generate_architecture_map.py --check`, and passes `git diff --check`.

## Callers checked

- `.github/workflows/ci.yml`: calls `python3 -I -B tools/audit_privacy.py` in `fast-checks`, `python3 -I -B tools/audit_provenance.py` in `rust-fmt-and-provenance`, `python3 -I -B tools/generate_architecture_map.py --check` in `fast-checks`, and `unittest` discovery on `test_audit_privacy.py` and `test_provenance_audit.py` in `python-tools` — pure-Python checks exercised directly above (`audit_provenance.py` CLI verified at `b0d81251` and `test_provenance_audit.py` re-verified at `726a98b9`).
- `tools/rollup_merge.py`: calls `tools/audit_provenance.py` and `tools/generate_architecture_map.py --check` in `post_checks` — exercised via `test_rollup_merge.py` (22 passed).
- `tools/package_playtest.py`: shares asset provenance manifest invariants — exercised via `test_package_playtest.py` (19 passed).

## Limitations

- Pure Python and documentation slice; no `cargo` build/test/clippy, hidden Vulkan GPU capture, Blender run, or human playtest was executed (runtime timings `unknown`).
- Syncing `tools/package_playtest.py` `CRLF_NORMALIZED_SUFFIXES` to import `audit_provenance.TEXT_CRLF_SUFFIXES` is owned by the disjoint release-packager slice to avoid cross-slice file overlap.
- External local agent skill files outside the repository worktree are out of repository commit scope and were not modified here.
