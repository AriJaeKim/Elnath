# Fluent locale parity auditor

- Date: 2026-12-25 JST
- Tested commit: `f6d1a928f3b4592687a7919e46a68b79181a7de2`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7 (pure stdlib; no Rust or GPU build)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/audit_locales.py` | pass, exit 0 (`en-US.ftl` and `ja-JP.ftl`: 244 keys, 28 `help-*` card keys, UTF-8 OK, LF OK, 0 errors) | 0 | 0 |
| `python -I -B tools/audit_locales.py --json` | pass, exit 0 (`status: "pass"`, `total_keys: 244`, `help_key_count: 28`, 0 errors) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py" -v` | 17 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Callers checked

- `tools/audit_locales.py`: CLI entry point exercised directly in both human-readable and `--json` modes against `assets/locales/` and synthetic temporary directories via `tools/test_audit_locales.py`.
- `audit_locales.audit_locales`, `audit_locales.parse_ftl_file`, `audit_locales.extract_placeholders`, `audit_locales.format_human_report`: exercised directly by the 17 unit and subprocess CLI tests in `tools/test_audit_locales.py`, including select-expression default-variant cardinality checks (`0`, `1`, `>1`, and nested selects).
- No Rust runtime caller exists; this is a standalone developer and CI audit tool.

## Limitations

- Pure Python stdlib tool only; no Rust build, cargo test, or GPU run was executed and no existing `.rs`, `tools/*.py`, or `assets/locales/*.ftl` files were modified.
- Checks Fluent message/term headers, multiline continuations, select expressions (including requiring exactly one `*`-prefixed default variant per select), `{ $var }` placeholder set parity, duplicate/missing/extra keys, non-empty values, strict UTF-8 (no BOM), and LF-only line endings; it does not evaluate Fluent message reference resolution or full runtime formatting semantics.
