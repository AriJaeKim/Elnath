# Privacy and provenance auditor hardening

- Date: 2027-01-02 JST
- Tested commit: `b0d81251ea276d56ef3155bffbc81b6e4f48e4ed`
- Base: `origin/main` at `f24ef6efda4d0a5d35248211dffbb90ede511673`
- Host: Windows 11 x86_64, Python 3 (pure Python and docs only; no Cargo build, GPU or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_audit_privacy.py"` | 15 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_provenance_audit.py"` | 26 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_architecture_map.py"` | 12 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_rollup_merge.py"` | 22 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_package_playtest.py"` | 19 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 899 crates, 62 assets, 39 SPDX) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `git diff --check f24ef6efda4d0a5d35248211dffbb90ede511673..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`tools/audit_privacy.py` (`tools/test_audit_privacy.py`):**
  - Added `detect_bom_encoding()` covering UTF-16LE, UTF-16BE, UTF-32LE and UTF-32BE BOMs (plus UTF-8 BOM stripping), probing the 8 KiB prefix with strict multi-byte decoding (handling UTF-16 surrogate pairs straddling byte 8,192) before checking for decoded `NUL` characters so UTF-16BE and UTF-32LE/BE text files are audited while binary files with leading BOM bytes still skip.
  - Hardened `audit_repo()` and `read_text_if_not_binary()` to refuse opening or traversing symlinks and Windows reparse points, scanning stored symlink link targets for privacy patterns and reporting `[symlink-escape]` whenever a tracked link resolves outside the repository root.
  - Removed the blanket `assets/` prefix from `EMAIL_EXEMPT_PREFIXES` so all text files under `assets/` (`.ftl`, `.json`, `.md`, `.svg`, `.gltf`) are scanned for personal email addresses.
  - Moved synthetic test domains (`evil.com`, `db.hunter.example`, `leak.example`) out of global `ALLOWED_EMAIL_DOMAINS` into `TEST_ONLY_EMAIL_DOMAINS`, allowed only inside dedicated `.py`/`.rs` test files or Rust `#[cfg(test)]` / `#[test]` character spans computed via `lint_hotpaths.sanitize_rust`.
  - Scoped the `crates/elnath_client/src/introspect.rs` path exemption (`PATH_CFG_TEST_ALLOWLIST`) strictly to its `#[cfg(test)]` / `#[test]` character spans so production code and comments in `introspect.rs` stay audited.
  - Broadened `personal-pc-hostname` to catch `<name>[-_]pc` and `pc[-_]<digits/alnum>` forms while excluding generic platform/hardware/code tokens (`Windows-PC`, `graphics-pc`, Rust target triples, program-counter snake_case identifiers).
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
- **Good Coding Practices Pass:** Reuses `tools/_win_which.py` and `lint_hotpaths.sanitize_rust` without leaking `tools/` onto `sys.path`, uses named constants (`BINARY_PROBE_BYTES`), refuses symlink/reparse traversal, sets `allow_abbrev=False`, passes 41 targeted auditor tests plus 53 caller/index tests, passes both live repo audits, passes `generate_architecture_map.py --check`, and passes `git diff --check`.

## Callers checked

- `.github/workflows/ci.yml`: calls `python3 -I -B tools/audit_privacy.py` in `fast-checks`, `python3 -I -B tools/audit_provenance.py` in `rust-fmt-and-provenance`, `python3 -I -B tools/generate_architecture_map.py --check` in `fast-checks`, and `unittest` discovery on `test_audit_privacy.py` and `test_provenance_audit.py` in `python-tools` — all exercised directly above.
- `tools/rollup_merge.py`: calls `tools/audit_provenance.py` and `tools/generate_architecture_map.py --check` in `post_checks` — exercised via `test_rollup_merge.py` (22 passed).
- `tools/package_playtest.py`: shares asset provenance manifest invariants — exercised via `test_package_playtest.py` (19 passed).

## Limitations

- Pure Python and documentation slice; no `cargo` build/test/clippy, hidden Vulkan GPU capture, Blender run, or human playtest was executed (runtime timings `unknown`).
- Syncing `tools/package_playtest.py` `CRLF_NORMALIZED_SUFFIXES` to import `audit_provenance.TEXT_CRLF_SUFFIXES` is owned by the disjoint release-packager slice to avoid cross-slice file overlap.
- External local agent skill files outside the repository worktree are out of repository commit scope and were not modified here.
