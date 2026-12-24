# Domain Tool Ruleset (`AGENTS.md` + `docs/TOOL_RULESET.md`)

- **Date (JST):** 2026-12-24
- **Branch:** `feat/m0-domain-tool-ruleset`
- **Scope:** Docs-only governance update recording the canonical domain-to-tool matrix (Bevy, Blender/MCP, VRM 1.0, `meshoptimizer`/`gltfpack`, Ajian Motion MIT engine, `handcraft`, ThreadFit MIT cloth patterns, KawaiiPhysics MIT spring patterns, `Silk`, `Masonry`, `rhubarb-lip-sync`, `bevy_rapier3d`, `Lightyear`+`bevy_replicon`, PostgreSQL 18.7, `Stateright`+`Proptest`, `Fluent Rust`, `marimo`+`plotly`), explicit license/reference-only exclusions, and the mandatory per-slice Performance Pass & Good Coding Practices Pass in `docs/TOOL_RULESET.md` and `AGENTS.md`.
- **Checks:**
  - `python -I -B tools/generate_architecture_map.py --check`
  - `python -I -B tools/audit_provenance.py`
  - `git diff --check origin/main`
- **Limitations:** Docs-only change; no Rust/shader/asset files modified and no Cargo builds required.
