# Fix L4: Python tooling fixes, architecture map truth, and doc-truth updates

- Date: 2026-12-25 JST
- Tested commit: `a29c0bbb88167b609a9aedcbce9db023ac0afc85`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows 11, CPU only, Python 3.14 (standard library; Pillow not installed; zero Rust changes or builds)

## Summary of changes

- **`tools/validate_props.py` (Bug #14) + `tools/test_validate_props.py`:** Split `ATTRIBUTE_TYPES` into exact singletons (`POSITION`, `NORMAL`, `TANGENT`) and `_[0-9]+`-indexed families (`TEXCOORD_n`, `COLOR_n`, `JOINTS_n`, `WEIGHTS_n`) so invalid attribute names like `TEXCOORD` or `POSITION_foo` are rejected; validated `indices` requires `("SCALAR", 5121 | 5123 | 5125)` and `JOINTS_n` requires `componentType in (5121, 5123)`; generalized `JOINTS_n`/`WEIGHTS_n` set pairing.
- **`tools/audit_provenance.py` (Bug #15) + `tools/test_provenance_audit.py`:** Required `isinstance(metadata.get("resolve"), dict)` and `isinstance(metadata.get("workspace_members"), list)` in `audit_crates` (raising `ValueError` instead of `TypeError` on `--no-deps` or silent `DIRECT_LICENSES` bypass); dropped `--exclude-standard` when scanning `assets/` so gitignored untracked files under `assets/` are caught; added `.svg` and `.gltf` to case-insensitive text CRLF normalization alongside `.md` and `.ftl`.
- **`tools/optimize_meshes.py` (Bug #7) + `tools/test_optimize_meshes.py`:** Hardened `values()` and `primitive()` against negative/non-int accessor/bufferView indices and masked negative `byteOffset` values; strengthened `contract()` to preserve `extensionsRequired`, ordered `materials`, joint indices in `skins`, and multiset (`Counter`) counts for `morph targets` and `attributes` across primitives sharing a material; added `find_binary()` to block bare executable resolution from `Path.cwd()` and rejected symlinked `--output` paths before running `gltfpack`.
- **`tools/generate_architecture_map.py` (P0-3 / P1-11) + `tools/test_architecture_map.py` + `docs/ARCHITECTURE_MAP.md`:** Classified binary-only crates (`elnath_client`) as `bin` (removing false `lib` target, `Library surface`, and 108 false orphan entries); included `build.rs` (`build`) and `examples/bench_sim.rs` (`example`) plus macro-expanded Victorian PBR sheets (`assets/textures/victorian/*.png`, 15 entries); excluded inline and external `#[cfg(test)]` modules (including `#[path = "..."]`) and integration tests from production `Bevy systems`, resource ownership, and `Embedded content and I/O`; resolved `add_plugins(...)` → `Plugin::build`, balanced `add_systems(...)` expressions, turbofish calls, `use crate::{self as alias}`, `.map`/`.map_or` callbacks, and `#[serde(with = "mod")]` modules deterministically.
- **Doc-truth fixes (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`):** Separated `Simulation::has_line_of_sight` (`Live & Wired` via `practice::stage`/`practice::fight`), `Simulation::reach` (`Terrain::sight_line_clear`), and `Atlas::has_line_of_sight` (`Tests only`); corrected `Game::retry` (`Duplicate command replay`) status to `Tests only` for duplicate-ID replay; updated `RegionGenerator::generate` to `Live & Wired` in `elnath_client` and `elnath_server`; marked sheer tights complete/wired; replaced stale `"No tissue solver"` in `docs/SYSTEMS.md`, stale `--features desktop --bin valley` in `docs/BACKLOG.md`, Fluent counts `243/27` → `244/28`, provenance asset count `41` → `42`, and stale `"planned next"` depth-effects wording.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 185 | 0 | 1 module import error (`tools/test_textures.py` requires Pillow `PIL`, absent in this environment) |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 884 crates, 42 assets, `graph_checked=true`) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Per-slice gates (`docs/TOOL_RULESET.md` §3)

- **Domain Tool Alignment:** Pass. All fixes stay inside canonical Python standard-library tooling and Markdown docs; zero new dependencies added.
- **Performance Pass:** N/A (non-runtime Python tooling and documentation slice; zero Rust source or runtime simulation/render changes).
- **Good Coding Practices Pass:** Pass. Inputs validated explicitly (`is_count`, `isinstance`, `find_binary` CWD guard), deterministic ordering preserved (`dict.fromkeys` in map generation), targeted regression tests added for every bug, `generate_architecture_map.py --check`, `audit_provenance.py`, and `git diff --check` green.

## Callers checked

- `tools/validate_props.py`: exercised via `tools/test_validate_props.py` (17 tests, including real bundled `assets/avatars/yura.vrm` and `assets/avatars/traveler-layered.vrm`).
- `tools/audit_provenance.py`: exercised via `tools/test_provenance_audit.py` (23 tests) and live CLI run against workspace `Cargo.lock` / `assets/PROVENANCE.json` (884 crates, 42 assets).
- `tools/optimize_meshes.py`: exercised via `tools/test_optimize_meshes.py` (11 tests, including real bundled `assets/avatars/traveler-layered.vrm` inspection and mocked `gltfpack` contract checks).
- `tools/generate_architecture_map.py`: exercised via `tools/test_architecture_map.py` (8 tests) and `tools/generate_architecture_map.py --check` against regenerated `docs/ARCHITECTURE_MAP.md`.

## Limitations

- `tools/test_textures.py` could not import because Pillow (`PIL`) is not installed in this Python 3.14 environment.
- No Rust build, Cargo test, GPU/Vulkan capture, or human playtest was run because this slice makes zero Rust or runtime asset changes.
- External binaries (`glTF-Validator`, `gltfpack`, `sculta`) were mocked in unit tests and not invoked live.
