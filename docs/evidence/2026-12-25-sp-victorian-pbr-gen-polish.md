# Victorian PBR texture generator polish (Silver Palace detail and wrought-iron/brass trim)

- Date: 2026-12-25 JST
- Tested commit: `1b06eba7004c894d562359f67aef428f9a16af4d`
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows, Python 3.14 (pure stdlib only, no Pillow, no Rust builds, no GPU runs)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_victorian_pbr_textures.py" -v` | 48 | 0 | 0 |
| `python -I -B tools/generate_victorian_pbr_textures.py --check` | pass, exit 0 (15 sheets checked, 0 problems) | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Summary of changes

- Added opt-in `--silver-palace-detail`, `--seed`, and `--all` flags to `tools/generate_victorian_pbr_textures.py` while keeping default output for `cobble`, `brick`, `plaster`, `timber`, and `slate` byte-for-byte identical to the 15 committed PNGs under `assets/textures/victorian/`.
- Added toroidal, purely algebraic, cross-platform deterministic detail helpers:
  - `weathered_stone_detail`: hairline micro-fissures, mineral pitting, and local-curvature shoulder chipping.
  - `mortar_micro_puddle_detail`: high-contrast dry mortar cavity darkening/occlusion plus leveled-meniscus micro-puddles with bounded wet roughness (`>= 0.11`, above Bevy's `0.089` floor).
  - `apply_silver_palace_detail`: material-aware orchestration for masonry, timber, and metallic trim.
- Added the optional procedural `wrought_iron_brass` Victorian trim PBR sheet (`OPTIONAL_MATERIALS` / `ALL_MATERIALS`) with hammered wrought iron, antique-brass beaded fillet rails, riveted strap bars with domed brass studs, and a diagonal iron lattice with 8-petal brass rosette medallions (populated metallic `B` channel in ORM).
- Added 12 new unit tests in `tools/test_victorian_pbr_textures.py` covering top/bottom and left/right wrap continuity, unit-length OpenGL tangent normals, `[0, 255]` ORM packing and metallic bimodality, micro-puddle contrast, weathered micro-relief, seed determinism, CLI write/`--check` round-trips, and zero Pillow import.

## Performance and coding-practices pass

- **Performance:** Trimmed redundant high-frequency fbm octaves in `weathered_stone_detail` and `mortar_micro_puddle_detail` (11 noise passes instead of 18), keeping full 512x512 generation under 5 s for `wrought_iron_brass` and ~7 s for `--silver-palace-detail` in pure Python stdlib.
- **Coding practices:** Preserved strict IEEE-754 exact operations (`+ - * / sqrt`, integer hashes, local deterministic PNG/deflate; zero `sin`/`cos`/`exp`/`pow`/`random`/Pillow), reused shared test validators (`_assert_normals_unit_and_outward`, `_assert_orm_valid_bytes_and_ranges`), and left `assets/textures/victorian/*.png` and `assets/PROVENANCE.json` untouched.

## Callers checked

- `tools/generate_victorian_pbr_textures.py` CLI (`--check`, `--silver-palace-detail`, `--out`, `wrought_iron_brass`): exercised directly and via `tools/test_victorian_pbr_textures.py`.
- `render`, `build`, `stale`, `wrought_iron_brass`, `weathered_stone_detail`, `mortar_micro_puddle_detail`, `apply_silver_palace_detail`: exercised by `tools/test_victorian_pbr_textures.py` (48 tests, 0 failures).
- No runtime Rust callers were modified or built in this pure-Python slice.

## Limitations

- Pure-Python tooling slice only: no Rust builds, no `assets/textures/victorian/*.png` regeneration, no Bevy runtime shader integration, and no GPU or human visual review of the new trim sheet or `--silver-palace-detail` outputs yet.
