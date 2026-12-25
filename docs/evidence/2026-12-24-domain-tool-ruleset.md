# Canonical Domain Tool Ruleset and Per-Slice Gates

- Date: 2026-12-24 JST
- Tested commit: `d0c8066fa89273dc2dcbf4a07ca841208ab04bdd`
- Base: `origin/main` at `67cbb6353f4ec6413741dab9a5db91e9a59655ee`
- Host: Windows (`primary Windows 11 desktop`), CPU, docs-only (no Rust build)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 42 assets, 884 crates, 0 errors) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Callers checked

None (docs-only change; no Rust, shader, or runtime files modified). Cross-checked `AGENTS.md`, `docs/TOOL_RULESET.md`, and `OSS_LANDSCAPE.md` against `origin/main` (`67cbb6353f4ec6413741dab9a5db91e9a59655ee`).

## Limitations

- Docs-only PR: no Cargo builds, Rust tests, or GPU captures were run (`N/A` per `docs/TOOL_RULESET.md §3`, no runtime effect).
- No human playtest (not applicable to documentation).
