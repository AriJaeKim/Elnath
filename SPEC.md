# Elnath — Starter Architecture & Technical Spec (v0.2)

**Date:** 2026-12-16 (JST)
**Status:** Draft (Engine Stack Locked — Pre-M0)
**Scope:** Open-source project under the [MIT license](LICENSE).
**Target Runtime:** Native desktop Rust (**Bevy `0.20.1`** client) + **separate headless authoritative Rust simulation core (`bevy_ecs 0.20.1`)**

---

## 1. Vision & Scope
Build an open-source anime cel-shaded open-world MMO inspired by fantasy/isekai open-world anime MMOs, developed in the open from commit one, where the world is not static: new zones, towns, dungeons, faction conflicts, quests, and dynamic events are **auto-generated and evolved over time** in response to player activity while staying strictly deterministic, balanced, and visually cohesive.

### Visual Fidelity Target
**Silver Palace** is the primary graphical benchmark for a semi-PBR Victorian-noir anime hybrid. `RenderStyleMode::Hybrid` is the default. ZZZ cel shading is optional through `RenderStyleMode::Zzz`. The engine stack in §2 does not change.

| Area | Target |
|---|---|
| Character models | Facial silhouette, eyes, nose, mouth, hands and feet anatomy. |
| Layered clothing | Piping, lace, embroidery, seams and hardware. Realistic sheer tights by denier with Fresnel skin show-through. PBR contrast between wool, silk, leather and metal. |
| Secondary motion | Weighted cloth, hair and ribbon dynamics. |
| Rendering and world | Atmospheric shaders, lighting contrast, contact shadows and world/environment detail. |

These are targets, not implemented features. Silver Palace is a reference only: all shipped work is clean-room under the licensing and public-hygiene rules below, with no extracted, traced or copied assets, characters or names. The public repository stays SFW.

### Open-Source & Public-Dev Guardrails (Day 1)
- **License:** [MIT](LICENSE).
- **Clean dependency & asset policy:** Permissive dependencies only; bundled/test assets must be `CC0` / `MIT` / `Apache-2.0` with clear provenance. No proprietary binaries in the repo.
  - **Direct dependencies:** `MIT`, `Apache-2.0`, `BSD`, `Zlib`, `PostgreSQL`.
  - **Transitive dependencies** may also carry these permissive licenses, which add notice requirements and no copyleft: `BSL-1.0` (Boost Software License 1.0), `ISC`, `MIT-0` and `Unicode-3.0`. A crate offered under a choice of licenses is taken under an allowed one.
  - **Excluded at any depth:** `GPL`, `AGPL`, `LGPL` as the only option, `MPL-2.0`, the Business Source License (`BUSL-1.1`; not the Boost license, whose SPDX identifier is `BSL-1.0`) and `CC-BY-NC`.
  - **Lockfile-only MPL-2.0** ([decision #10](MECHANICS_LOCK.md#locked-decisions)): an `MPL-2.0` package is allowed only when it appears in `Cargo.lock` and links into no build. This covers `dyn-eq 0.1.4` only.
  - **Bevy default font** ([decision #11](MECHANICS_LOCK.md#locked-decisions)): a named `OFL-1.1` exception for that one font, with its license in `NOTICE`.
  - Automated provenance audit (`tools/audit_provenance.py`, enforced in `.github/workflows/ci.yml`): verifies all 862 locked Cargo packages against the direct/transitive allowlists above (with an exact inactive-feature pin for `dyn-eq 0.1.4` under disabled `lightyear/leafwing`) and checks every tracked asset against `assets/PROVENANCE.json`.
- **Public hygiene:** Maintain `LICENSE`, `NOTICE`, and `THANKS.md` in the same PR as any adapted upstream code; never commit secrets, personal host paths, or internal project references.

### Non-Goals (v0.2)
- No web/mobile/console ports until the Windows/Linux native vertical slice is playable.
- No closed-source or non-commercial/copyleft-trapped engine lock-in (rejected: Unity/Unreal/Talos closed engines, **SpacetimeDB 2.18.0** due to BSL 1.1 1-instance cap / 2031 AGPLv3, and **Ambient** due to indefinite pause).
- No unvalidated runtime LLM code execution on game servers — all generated world content compiles through a strict typed Content IR outside the authoritative tick.

---

## 2. Selected Stack for M0–M3

Versions below are integration targets. Verify the resolved Cargo features, dependency licenses and native client/headless builds before recording a successful pin.

| Layer | Pinned Crate / Tool | License | Role |
|---|---|---|---|
| Client Engine | `bevy 0.20.1` (`wgpu 30.x`, custom WGSL) | MIT OR Apache-2.0 | Native desktop client, custom cel/MToon rendering, hot-reload shaders |
| Headless Server Core | `bevy_ecs 0.20.1` + `bevy_app 0.20.1` | MIT OR Apache-2.0 | Separate CPU-only authoritative zone sim (shared components, zero GPU) |
| VRM 1.0 & Cel Shading | `bevy_vrm1 0.11.1` (`not-elm/bevy_vrm1`) | MIT OR Apache-2.0 | VRM 1.0, VRMA, MToon materials, dedicated outline pass, spring bones, look-at |
| Physics | `bevy_rapier3d 0.37.0` + `rapier3d 0.36.1` | Apache-2.0 | 3D movement, collision, hitboxes |
| Networking | `lightyear 0.31.0` (UDP + netcode) | MIT OR Apache-2.0 | Client prediction, reconciliation, interpolation, AOI interest management |
| Replication | `bevy_replicon 0.45.11` (via Lightyear) | MIT OR Apache-2.0 | Authoritative entity/component replication |
| Persistence | PostgreSQL `18.7` | PostgreSQL License | Durable world deltas, characters, inventories, faction state |
| Runtime Audio | `bevy_audio 0.20.1` | MIT OR Apache-2.0 | Spatial SFX and adaptive music playback |
| Offline Assets / QA | `zeux/meshoptimizer` (`gltfpack`), `wrong-nebula/bonedry`, `zhojyu/nedo`, `Leonxlnx/earshot`, `ACE-Music/ACE-Step-1.5`, `EL4CTEO/blender-skills` | MIT / Apache-2.0 | LOD/compression, headless rigging/cloth R&D, neural soft-body R&D, $0 SFX/BGM, Blender cel/deformation QA |

*Watchlist fallback / challenger:* **Godot `4.8`** (MIT; `gdext` is MPL-2.0) as visual-editor fallback; **`ponkoengine/ponko 0.2.0`** (MIT/Apache-2.0, 6 weeks old, no CI yet) tracked for build/ECS speed and native agent MCP patterns.

---

## 3. Core Subsystems

### 3.1 Anime Cel-Shading, VRM 1.0 & Crowd LOD (`wgpu`)
- **Avatar pipeline:** Start with `bevy_vrm1 0.11.1` (VRM 1.0 + VRMA + MToon stepped diffuse/rim + dedicated outline pass + spring bones + look-at). Validate outline width, facial lighting, transparent hair, expression blending, and spring colliders early on representative production avatars.
- **Cloth & soft-body:** Spring bones do not replace general cloth simulation; budget separately for skirts/coats and evaluate `bonedry` XPBD / `zhojyu/nedo` (~110K-param Apache-2.0 neural solver) for hero-tier secondary motion.
- **Open-world & crowd efficiency:** Distance-based animation tick throttling, bone/LOD reduction, material consolidation, texture residency budgets, progressively disabled secondary physics beyond camera radius, and **octahedral impostors** for distant horizon forests.

### 3.2 Deterministic Simulation & Authoritative Networking
- **Server-first headless core:** Keep rendering, cosmetic spring/cloth physics, and audio strictly client-side. Authoritative simulation runs in a separate `bevy_ecs` workspace crate with explicit system ordering, seeded RNG streams, deterministic input ordering, and snapshot/event-log serialization.
- **Multiplayer architecture:** Authoritative zone shards using `lightyear 0.31.0` + `bevy_replicon 0.45.11` with spatial AOI subscriptions, client-side prediction/reconciliation, and PostgreSQL `18.7` persistence for durable world state.
- **Fast dev iteration:** Isolate simulation crate, strip unused Bevy features, enable dev dynamic linking where supported, and keep Content IR data hot-reloadable without recompiling Rust.

### 3.3 Auto-Generated Living World (Typed Content IR)
Keep AI generation **strictly outside the authoritative tick**:
- An offline/scheduled pipeline proposes world mutations (new biome chunks, landmarks, NPCs, faction goals, quests, loot tables) in a versioned, schema-validated **Content IR**.
- Deterministic validators check navmesh connectivity, combat DPS/HP bounds, drop-rate caps, and economy invariants before promotion.
- Accepted mutations are logged as versioned world deltas so replay re-applies recorded decisions and never re-runs generative models.

### 3.4 Agentic Verification & Introspection ("Argus"-Style Layer)
- **Bounded MCP inspection contracts** (inspired by `unity-mcp` + `ponko`): cursor-paginated, depth-limited scene hierarchy; filtered console/log reads; async playtest jobs returning job ID + progress polling.
- **Deterministic replay diagnostics:** Expose frame/tick number, RNG seed, state hash, replay ref, input-routing state, and step/inspect/diff/rewind commands for headless CPU swarm tests.
- **Visual regression:** Fixed-camera, fixed-seed render checks for cel-outline stability and frame luminance bounds.

---

## 4. Vertical Slice Milestones & Acceptance Targets

[The flooded road](./CORE_LOOP.md) is the common fixture across milestones. It tests the premise in one valley before expanding the map or measuring MMO capacity. Use semantic interaction intents from the start so desktop and XR can drive the same rules.

- **M0 — Headless Deterministic Simulation & Content IR**
  - Run the valley fixture from commission through repair and the follow-up commission using typed, versioned Content IR, a CPU-only `bevy_ecs` simulation (30 Hz for the M0 flooded-road expedition fixture; 60 Hz for authoritative region simulation), stable IDs, snapshots and replay hashes. Use a single known seed and bounded content first.
  - Verify restore and duplicate commands through the same interface as the eventual clients. Run a separate real-inference smoke for the potter and apprentice. Record accepted decisions for deterministic replay.
- **M1 — Cel-Shaded Visual Slice**
  - Play the same valley in Bevy `0.20.1` with a VRM avatar and readable route cues. Test player comprehension and the first consequential choice. Trial a reversible combat encounter after the baseline hazard works. Evaluate one desktop/XR interaction with the same commands.
- **M2 — Multiplayer Shard & Load Testing**
  - Prove two clients can complete the repair together and observe the same committed result after restart. Integrate Lightyear prediction and interpolation, PostgreSQL persistence and reconnect. Then measure AOI and bot load.
- **M3 — Living World Evolution Loop**
  - Generate and validate multiple versions of the valley loop. Show a later world change that preserves earned credits and live commitments. Extend recovery, then profile crowd LOD and zone transfers as the world expands.

### Proposed Acceptance Targets
- **Client:** 60 FPS at 1080p with representative production VRM avatars.
- **Server:** 60 Hz authoritative region simulation with p99 tick time `< 16.6 ms` (the M0 flooded-road expedition fixture runs at 30 Hz with p99 tick time `< 33.3 ms`).
- **Determinism:** Identical replay hashes across repeated runs of the same build.
- **Scale:** Headless density benchmarks at `100`, `500`, and `1,000` connected bots (tracking visible entities separately), recording CPU/GPU frame time, RSS, VRAM, network bytes/player, and incremental build time.
- **Release coverage:** Every NPC archetype has a model-backed choice and dialogue path with persistent personal history. Full VR play and broader devices require hardware evidence. See the [NPC release gate](./OSS_LANDSCAPE.md#small-model-deployment-and-release-gate) and [device plan](./OSS_LANDSCAPE.md#devices-and-xr).

---

## 5. Open Decisions
**Combat style:** Action real-time (dodging/combos) vs. hybrid tab-target/skill-bar. [Decision #3](MECHANICS_LOCK.md#locked-decisions) sets the test: one optional training-post encounter for both styles. The style itself is still open.
