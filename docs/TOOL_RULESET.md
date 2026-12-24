# Elnath Domain Tool Ruleset

Canonical tool selection and engineering gates for every domain touched in Elnath (`AriJaeKim/Elnath`, public MIT, strictly SFW). Whenever building a new feature, slice, asset, shader, physics pass, or tool, use the locked tool for its domain below rather than hand-rolling a parallel implementation or introducing an unvetted substitute.

## 1. Domain-to-Tool Matrix

| Domain | Canonical Tool / Stack | Scope & Rules | License / Boundary |
|---|---|---|---|
| **Core Engine & ECS** | **Bevy `0.20.1`** (`wgpu` / Vulkan) + `elnath_sim` / `elnath_core` | Single authoritative 60 Hz simulation in `elnath_sim`; desktop and terminal submit semantic intents through `Journal`. Keep rendering, device input, and presentation time out of replay. | `MIT` / `Apache-2.0` |
| **3D Modeling, Rigging & VRM Export** | **Blender** + **Blender MCP** (`rust-blender-mcp` / `blender` MCP `bpy`) → **VRM 1.0** (`bevy_vrm1 0.11.1`) | Modular all-quad cages, `_SOFT_*` 9-region vertex-weight masks, `VRMC_springBone` chains, clean UVs/materials. Validate exports with Khronos `glTF-Validator`; rest-pose garment clipping lint via external read-only `wrong-nebula/sculta` (`sculta lint` subprocess only, never linked/vendored or used to write VRMs). | Engine/assets `MIT` / `Apache-2.0` / `CC0`; `sculta` is `GPL-3.0` dev-time external CLI only |
| **Mesh & LOD Optimization** | **`meshoptimizer` / `gltfpack`** | Vertex-cache/overdraw optimization and 3-tier LODs for high-poly avatars (e.g., Yura) and world props; verify VRM extensions, skins, and expressions round-trip cleanly. | `MIT` |
| **Motion & Procedural Locomotion / Gestures** | **Ajian Motion** (`Ajian-Motion/ajian-motion` `v6.3.0`) | Canonical procedural locomotion, support/balance, and coordinated full-body gestures (`movement/`, `runtime/`, `rig.json`, `examples/`). Port into Elnath cleanly; propose general improvements upstream to `Ajian-Motion/ajian-motion` via PR (ask Ariel before opening external PRs). | **MIT engine code ONLY.** **NEVER** commit `Ajian-AC02.ajian`, `Start.html`, or any private `ajian-motion-beta` files to `AriJaeKim/Elnath`. |
| **Hands & Grips** | **`kevintngo/handcraft`** + VRM finger chains | Bilateral 60 FPS hand/grip animations with wrist-relative orientation and joint masks (`locomotion::pose`). Keep contact timings strictly presentation-only. | `MIT` |
| **Cloth Movement Simulation** | **ThreadFit (`0.4.0-rc.6`)** patterns + **KawaiiPhysics** patterns + Elnath `--secondary xpbd` | Clean-room Rust port of `ycwdjb599-hub/ThreadFit` into `secondary/cloth.rs` (one-way ordered inner→outer garment layer separation, per-part cloth sleep `LocalSleep`, distance LOD) + `pafuhana1213/KawaiiPhysics` into `secondary/spring.rs` & `contact.rs` (directional cone/planar limits, shared presentation-only wind, Rapier world collision) + calibrated Yura XPBD collision probes. | **MIT code ONLY.** Exclude proprietary `ThreadFit` `examples/ac03/sample/` assets; no C++ FFI or UE code. |
| **Soft-Tissue Emulation** | **Elnath `soft_tissue.rs`** (GPU vertex-shader uniform path + runtime garment-following coupling) | Live 9-region `_SOFT_*` solver (`BREAST_L/R`, `GLUTE_L/R`, `THIGH_INNER_L/R`, `THIGH_OUTER_L/R`, `BELLY`) with runtime multi-mesh garment coupling and layer-gap guards. Prefer GPU vertex-shader deformation over per-frame CPU mesh uploads. | `MIT` (`zhojyu/nedo` `.pt` weights are non-commercial — never ship) |
| **Character Shading & Materials** | **`Silk`** (`silk.wesl` / `silk.rs`) | Silver Palace stylized-PBR default: directional cast shadows (`fetch_directional_shadow`), prepass normals (`mask.wesl`), dual-band Kajiya-Kay hair, Charlie cloth/wool/tights sheen, anisotropic satin, GGX leather/metal/gold, specular AA, rain wetness, AgX + SMAA, plus 3-Mode Style Switcher (`Hybrid` default / `Endfield` Semi-PBR / `ZZZ` Cel-Toon) on one canonical mesh + PBR sheets. | `MIT` |
| **World Shading, Lighting & Textures** | **`Masonry`** (`masonry.wesl` / `world.wgsl` / `gleam.wgsl`) + `tools/generate_victorian_pbr_textures.py` | `ExtendedMaterial<StandardMaterial, _>` Victorian PBR world, rain wetness/puddles, wet-cobble GGX lamp specular, SSAO, `ContactShadows`, local `FogVolume`, AgX grade. Deterministic Python/Pillow 512×512 albedo/normal/ORM sheet generator. | `MIT` |
| **Facial Rig, Expressions & Lip Sync** | **VRM 1.0 expressions** + `viseme::spectrum` + **`DanielSWolf/rhubarb-lip-sync`** | Clean-room view-dependent anime face corrective blendshape arbitration; live spectral audio (`viseme::spectrum`) for real-time audio; external offline `rhubarb-lip-sync` CLI emitting JSON viseme timing cues for authored NPC lines/QA (do not port to Rust). | `MIT` |
| **3D Physics, Collision & IK** | **`bevy_rapier3d 0.37.0`** + two-bone IK + explicit Rust enum FSM | Single 3D physics owner for movement, collision, and hitboxes; zero-alloc two-bone foot/hand IK on uneven terrain; explicit Rust enum hierarchical action/combat state machine. | `Apache-2.0` / `MIT` |
| **Multiplayer, Netcode & Persistence** | **`Lightyear 0.31.0`** + **`bevy_replicon 0.45.11`** + **PostgreSQL 18.7** + **`Stateright` / `Proptest`** | Authoritative 60 Hz zone server, client prediction/reconciliation, AOI cells, BLAKE3 seat tokens & revocation; single-transaction PostgreSQL commits with double-entry ledger invariants; deterministic model checking for race & idempotency verification. | `MIT` / `Apache-2.0` / `PostgreSQL` |
| **Localization & Economy** | **`Fluent Rust`** (`en-US`, `ja-JP`) + **`marimo` + `plotly`** | Embedded Fluent bundles (zero replay/quest dependence on text); reactive Python 30/90/365-day faucet/sink & inflation simulations before locking economy invariants. | `MIT` / `Apache-2.0` |
| **Visual/Audio QA, Capture & Delivery** | **Elnath Vulkan QA** (`--qa-suite`, `--motion-qa`, `--render-qa`) + Python/Pillow + FFmpeg/Blender H.264 + Tailscale Taildrop | Offscreen Vulkan verification & proof contact sheets; local MP4 encodes + Taildrop (`ariels-s23-ultra:`) stay strictly outside Git. | `MIT` (local captures never committed) |
| **Repo Hygiene & Rollups** | **`tools/rollup_merge.py`**, `tools/generate_architecture_map.py`, `tools/audit_provenance.py`, GitHub Actions + CodeQL + OSV | One rollup PR per parallel wave; per-slice `docs/evidence/YYYY-MM-DD-<slug>.md`; mandatory architecture map & provenance checks on every PR. | `MIT` |

## 2. Explicitly Forbidden / Reference-Only Sources

Do **not** copy code, scripts, weights, or assets from these into `AriJaeKim/Elnath`:
- `nanocle/Charakuru` (`Source-Available License v2.0` — §4 forbids integration/redistribution; clean-room UX reference only).
- `Ajian-AC02.ajian`, `Start.html`, and private `ajian-motion-beta` files (character license; MIT applies only to public `Ajian-Motion/ajian-motion` engine code).
- `ycwdjb599-hub/ThreadFit` `examples/ac03/sample/` (proprietary non-redistributable sample assets; MIT applies to code only).
- `zhojyu/nedo` pretrained `.pt` weights, `hkchengrex/MMAudio` pretrained weights, `Sandflow-ai/sand3d` Dust 9B weights (non-commercial — study/R&D only).
- `ycwdjb599-hub/anime-character-studio` (no license — methodology study only, copy zero code/docs).
- Any Silver Palace, HoYoverse, or third-party game assets/extracts (visual benchmark only; all Elnath assets are clean-room).

## 3. Mandatory Per-Slice Gates (Every New Build)

Every implementation slice — before local sign-off and rollup — must pass all three gates:

1. **Domain Tool Alignment:** Uses the locked tool from §1 for every domain it touches. Any deviation or new dependency requires checking `OSS_LANDSCAPE.md`, verifying permissive licensing (`MIT`/`Apache-2.0`/`CC0`), and updating this ruleset in the same PR.
2. **Performance Pass:**
   - Zero hot-path heap allocations (`Vec`/`String` reuse or stack/ring buffers in 60 Hz ticks and per-frame systems).
   - Measured before/after metrics (CPU µs/tick, GPU p50/p95 ms at 1080p, draw calls, triangles, or bytes/sec) recorded in `docs/evidence/YYYY-MM-DD-<slug>.md`.
   - Respects the `<= 16.6 ms` p95 1080p GPU budget and preserves bit-for-bit BLAKE3 simulation replay parity.
3. **Good Coding Practices Pass:**
   - Reuse existing workspace helpers and proven MIT/Apache-2.0 crates first; never copy-paste logic across callers.
   - Single simulation authority (presentation never writes to `Journal` or alters replay digests).
   - Named constants with units (no unexplained magic numbers); validate untrusted inputs.
   - Clean `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, targeted unit + regression tests (with negative controls where applicable), `python -I -B tools/generate_architecture_map.py --check`, `python -I -B tools/audit_provenance.py`, and `git diff --check`.
   - Independent blind review (`ACCEPT`) on the exact HEAD commit before rollup/merge.
