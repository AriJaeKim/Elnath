# Elnath Domain Tool Ruleset

Canonical tool selection and engineering gates for every domain touched in Elnath (`AriJaeKim/Elnath`, public MIT, strictly SFW). Whenever building a new feature, slice, asset, shader, physics pass, or tool, use the locked tool for its domain below rather than hand-rolling a parallel implementation or introducing an unvetted substitute.

Each row distinguishes what is **Current on `main`** from what is **Planned / Target** (not yet merged on `main`).

## 1. Domain-to-Tool Matrix

| Domain | Canonical Tool / Stack | Current on `main` vs. Planned / Target | License / Boundary |
|---|---|---|---|
| **Core Engine & ECS** | **Bevy `0.20.1`** (`wgpu` / Vulkan) + `elnath_sim` / `elnath_core` | **Current:** Single authoritative 60 Hz simulation in `elnath_sim`; desktop and terminal submit semantic intents through `Journal`. Keep rendering, device input, and presentation time out of replay. | `MIT` / `Apache-2.0` |
| **3D Modeling, Rigging & VRM Export** | **Blender** + **Blender MCP** (`bpy`) → **VRM 1.0** (`bevy_vrm1 0.11.1`) | **Current:** Modular all-quad cages, `_SOFT_*` 9-region vertex-weight masks, `VRMC_springBone` chains, clean UVs/materials. **Planned:** `glTF-Validator` prop gate; read-only external `wrong-nebula/sculta` (`sculta lint` subprocess only, never linked/vendored or used to write VRMs). | Engine/assets `MIT` / `Apache-2.0` / `CC0`; `sculta` is `GPL-3.0` external dev CLI only |
| **Mesh & LOD Optimization** | **`meshoptimizer` / `gltfpack`** | **Planned:** Vertex-cache/overdraw optimization and 3-tier LODs for high-poly avatars and world props; verify VRM extensions, skins, and expressions round-trip cleanly. | `MIT` |
| **Motion & Procedural Locomotion / Gestures** | **Ajian Motion** (`Ajian-Motion/ajian-motion` `v6.3.0`, commit `3b2d144`, see [OSS_LANDSCAPE.md](../OSS_LANDSCAPE.md#body-motion-and-secondary-animation)) | **Current:** `locomotion.rs` gait/turn/slope/jump/dodge blending. **Planned:** Procedural locomotion, support/balance, and coordinated full-body gestures (`movement/`, `runtime/`, `rig.json`, `examples/`); upstream general improvements to `Ajian-Motion/ajian-motion` via PR (confirm with Ariel before external PRs). | **MIT engine code ONLY.** **NEVER** commit `Ajian-AC02.ajian`, `Start.html`, or private beta files. |
| **Hands & Grips** | **`kevintngo/handcraft`** + VRM finger chains | **Planned:** Bilateral contact landmarks and grip references per [OSS_LANDSCAPE.md](../OSS_LANDSCAPE.md), with Elnath supplying the rotations and optional VRM finger chains in `locomotion::pose` (strictly presentation-only). | `MIT` |
| **Cloth & Spring Movement Simulation** | **ThreadFit (`0.4.0-rc.6`)** design reference + **KawaiiPhysics** design reference + VRM `VRMC_springBone` + Elnath `--secondary xpbd` | **Current:** Independent Rust spring/contact/XPBD solvers in `crates/elnath_client/src/secondary/` using ThreadFit and KawaiiPhysics as clean-room design references (zero imported code, no C++ FFI or UE code). **Planned:** Ordered inner→outer garment layer separation, per-part cloth sleep (`LocalSleep`), distance LOD, directional cone/planar limits, shared wind, and calibrated Yura `--secondary xpbd` probes. | **Clean-room design references only** (`MIT` code refs; exclude proprietary `ThreadFit` `examples/ac03/sample/` assets). |
| **Soft-Tissue Emulation** | **Elnath `secondary/soft_tissue.rs`** | **Current:** Live 9-region `_SOFT_*` spring-damper solver (`BREAST_L/R`, `GLUTE_L/R`, `THIGH_INNER_L/R`, `THIGH_OUTER_L/R`, `BELLY`) deforming masked body meshes on the CPU before skinning. **Planned:** Runtime multi-mesh garment-following coupling with layer-gap guards, and GPU vertex-shader uniform deformation to eliminate per-frame CPU mesh uploads. | `MIT` |
| **Character Shading & Materials** | **`Silk`** (`silk.wesl` / `silk.rs` / `mask.wesl`) | **Current:** Directional cast shadows (`fetch_directional_shadow`), prepass normals (`mask.wesl`), `smoothstep` cloth sheen, hair angel ring, skin scattering, per-surface rims, AgX + SMAA. **Planned:** Distinct Silver Palace material responses (dual-band Kajiya-Kay hair, Charlie cloth sheen, anisotropic satin, GGX leather/metal/gold, specular AA, rain wetness) and 3-Mode Style Switcher (`Hybrid` default / `Endfield` Semi-PBR / `ZZZ` Cel-Toon) on one canonical mesh + shared PBR sheets. | `MIT` |
| **World Shading, Lighting & Textures** | **`world.wgsl` / `mist.wgsl` / `lantern.wgsl`** + `tools/generate_victorian_pbr_textures.py` | **Current:** Painted world shader (`world.wgsl`, `mist.wgsl`, `lantern.wgsl`) and deterministic Python/Pillow 512×512 Victorian PBR texture sheet generator (`15` sheets). **Planned:** Victorian PBR world shader (`ExtendedMaterial<StandardMaterial, _>`, `masonry.wesl` / `gleam.wgsl`), rain wetness/puddles, wet-cobble GGX lamp specular, SSAO, `ContactShadows`, local `FogVolume`, and Noir AgX grade. | `MIT` |
| **Facial Rig, Expressions & Lip Sync** | **VRM 1.0 expressions** + `viseme::spectrum` + **`DanielSWolf/rhubarb-lip-sync`** | **Current:** VRM 1.0 expressions and live spectral vowel weights (`viseme::spectrum`). **Planned:** Clean-room view-dependent anime face corrective blendshape arbitration; external offline `rhubarb-lip-sync` CLI emitting JSON viseme timing cues for authored NPC lines/QA (do not port to Rust). | `MIT` |
| **3D Physics, Collision & IK** | **`bevy_rapier3d 0.37.0`** + two-bone IK + explicit Rust enum FSM | **Planned:** Single 3D physics owner for movement, collision, and hitboxes; zero-alloc two-bone foot/hand IK on uneven terrain; explicit Rust enum hierarchical action/combat state machine. | `Apache-2.0` / `MIT` |
| **Multiplayer, Netcode & Persistence** | **`Lightyear 0.31.0`** + **`bevy_replicon 0.45.11`** + **PostgreSQL 18.7** + **`Stateright` / `Proptest`** | **Current:** Authoritative 60 Hz zone server (`elnath_net`), client prediction/reconciliation, AOI cells, BLAKE3 seat tokens. **Planned:** Token revocation, login key service, WAN stress harness, single-transaction PostgreSQL 18.7 commits with double-entry ledger invariants, and test-only `Stateright` + `Proptest` race verification trial (not yet in `Cargo.lock`). | `MIT` / `Apache-2.0` / `PostgreSQL` |
| **Localization & Economy** | **`Fluent Rust`** (`en-US`, `ja-JP`) + **`marimo` + `plotly`** | **Current:** Embedded Fluent bundles (`en-US`, romanized `ja-JP`) with zero replay/quest dependence on text. **Planned:** Native Japanese glyphs, remaining HUD keys, and reactive Python 30/90/365-day faucet/sink & inflation simulations. | `MIT` / `Apache-2.0` |
| **Visual/Audio QA, Capture & Delivery** | **Elnath Vulkan QA** (`--qa-suite`, `--motion-qa`, `--render-qa`) + Python/Pillow + FFmpeg/Blender H.264 + Tailscale Taildrop | **Current:** Hidden Vulkan visual/motion/render QA suites; local MP4 encodes + proof sheets + Taildrop stay strictly outside Git. **Planned:** Windowless video/audio QA harness. | `MIT` (local captures never committed) |
| **Repo Hygiene & Rollups** | **`tools/rollup_merge.py`**, `tools/generate_architecture_map.py`, `tools/audit_provenance.py`, GitHub Actions + CodeQL + OSV | **Current:** One rollup PR per parallel wave; per-slice `docs/evidence/YYYY-MM-DD-<slug>.md`; mandatory architecture map & provenance checks on every PR. | `MIT` |

## 2. Explicitly Forbidden / Reference-Only Sources

Do **not** copy code, scripts, or assets from these into `AriJaeKim/Elnath` (see [OSS_LANDSCAPE.md](../OSS_LANDSCAPE.md) and [docs/BACKLOG.md](BACKLOG.md) for the full watchlist):
- `nanocle/Charakuru` (`Source-Available License v2.0` — §4 forbids integration/redistribution; clean-room UX reference only).
- `Ajian-AC02.ajian`, `Start.html`, and private `ajian-motion-beta` files (character license; MIT applies only to public `Ajian-Motion/ajian-motion` engine code).
- `ycwdjb599-hub/ThreadFit` `examples/ac03/sample/` (proprietary non-redistributable sample assets; MIT applies to code only).
- `ycwdjb599-hub/anime-character-studio` (no license — methodology study only, copy zero code/docs).
- Any Silver Palace, HoYoverse, or third-party game assets/extracts (visual benchmark only; all Elnath assets are clean-room).

## 3. Mandatory Per-Slice Gates (Every New Build)

Every implementation slice — before local sign-off and rollup — must pass all three gates (for docs-only or non-runtime slices with no compiled/runtime effect, mark runtime-only checks `N/A` with an explicit reason):

1. **Domain Tool Alignment:** Uses the locked tool from §1 for every domain it touches. Any deviation or new dependency requires checking [OSS_LANDSCAPE.md](../OSS_LANDSCAPE.md), verifying permissive licensing (`MIT`/`Apache-2.0`/`CC0`), and updating this ruleset in the same PR.
2. **Performance Pass:**
   - Zero hot-path heap allocations (`Vec`/`String` reuse or stack/ring buffers in 60 Hz ticks and per-frame systems).
   - Measured before/after metrics (CPU µs/tick, GPU p50/p95 ms at 1080p, draw calls, triangles, or bytes/sec) recorded in `docs/evidence/YYYY-MM-DD-<slug>.md` (or `N/A` with reason for non-runtime slices).
   - Respects the `<= 16.6 ms` p95 1080p GPU budget and preserves bit-for-bit BLAKE3 simulation replay parity.
3. **Good Coding Practices Pass:**
   - Reuse existing workspace helpers and proven MIT/Apache-2.0 crates first; never copy-paste logic across callers.
   - Single simulation authority (presentation never writes to `Journal` or alters replay digests).
   - Named constants with units (no unexplained magic numbers); validate untrusted inputs.
   - Clean `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, targeted unit + regression tests (or `N/A` with reason for docs-only slices), plus `python -I -B tools/generate_architecture_map.py --check`, `python -I -B tools/audit_provenance.py`, and `git diff --check`.
   - Independent blind review (`ACCEPT`) on the exact HEAD commit before rollup/merge.
