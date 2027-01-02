# Elnath project rules

## Character & Model Fidelity (Paramount)

3D character models are the foundation of how users and AI interact with Elnath. Keep refining models, texturing, shaders, human anatomy, flesh and physics emulation, and motion toward 1:1 parity with **Silver Palace**, the primary graphical benchmark for a semi-PBR Victorian-noir anime hybrid. Use `RenderStyleMode::Hybrid` by default and keep ZZZ cel shading optional through `RenderStyleMode::Zzz`. Keep characters highly customizable. Support modular, private, local mature/adult layers while keeping the public MIT repository strictly SFW.

### Visual fidelity benchmark: Silver Palace

**Silver Palace** (a UE5 high-detail Victorian-anime action RPG) sets the project-wide standard for visual fidelity and detail. It applies to characters, clothing, motion, rendering and the world. Judge visual work against all of:

- **Anatomy:** character models and the facial silhouette, eyes, nose, mouth, hands and feet.
- **Layered clothing:** piping, lace, embroidery, seams and hardware; realistic sheer tights by denier with Fresnel skin show-through; distinct PBR wool, silk, leather and metal.
- **Secondary motion:** weighted cloth, hair and ribbon dynamics.
- **Rendering and world:** atmospheric shaders, lighting contrast, contact shadows and environment detail.

It is a quality reference only. Build every model, texture, shader and animation clean-room. Never extract, trace or ship its assets, characters, names or other content. The strict MIT / Apache-2.0 / CC0 licensing and SFW public-repository rules still apply.

## Required references

Before planning, changing or reviewing gameplay, tools or architecture, read all four project references.

1. [Architecture map](docs/ARCHITECTURE_MAP.md) for entry points, call paths, state ownership and test locations.
2. [Feature catalog](docs/FEATURE_CATALOG.md) for player outcomes, current callers, evidence and gaps.
3. [Systems list](docs/SYSTEMS.md) for implementation boundaries, reference projects and integration decisions.
4. [Domain tool ruleset](docs/TOOL_RULESET.md) for the locked canonical tool per domain (current vs. planned) and the mandatory per-slice Performance + Good Coding Practices gates.

## Domain Tool Ruleset (Mandatory)

Whenever building something new in Elnath, use the locked canonical tool for each domain in [docs/TOOL_RULESET.md](docs/TOOL_RULESET.md) instead of hand-rolling parallel implementations:

- **Engine / ECS:** `Bevy 0.20.1` (`wgpu` / Vulkan) + single authoritative 60 Hz `elnath_sim` / `Journal`.
- **3D Modeling / Rigging / VRM:** Blender + Blender MCP (`bpy`) → VRM 1.0 (`bevy_vrm1 0.11.1`); `mesh_lod.rs` cache order and distance tiers, `tools/optimize_meshes.py` with optional `gltfpack`, `tools/validate_props.py` with optional `glTF-Validator`, and `tools/lint_layers.py` over read-only external `sculta lint` (GPL-3.0 CLI only) (current); open: `glTF-Validator` in CI, first real `gltfpack` and `sculta` runs.
- **Motion / Locomotion / Gestures:** `locomotion.rs` + `ajian_gait.rs`, the stride curves of **Ajian Motion** rewritten in Rust (current); `ajian_skills.rs` samples the stair, reversal, jump and crouch skills of the pinned `ajian-motion` crate (current; its vault, ladder, door, seating, pickup and terrain skills have no caller); `ajian_gestures.rs` samples four full-body gestures and `gesture_track.rs` plays and releases them (current; open: human review); planned support balance (`Ajian-Motion/ajian-motion` `v6.3.0`, commit `3b2d144`, **MIT engine code ONLY** — never commit `Ajian-AC02.ajian`, `Start.html`, or private beta files).
- **Hands / Grips:** `hand_pose.rs` using `kevintngo/handcraft` (MIT) contact landmarks/grip references + VRM finger chains (current; Elnath supplies rotations, prop grip points and a walking carry; open: bundle and tool meshes, human review).
- **Cloth / Springs / Soft-Tissue:** Clean-room independent Rust solvers (`cloth.rs` jacket/scarf/sleeve ordering, sleep/far upload skip and distance hold, `LocalSleep` sleep and distance hold for stock spring chains, `spring.rs` zero-alloc sleep and `> 11 m` distance hold for `--secondary xpbd`, `threadfit.rs`, `kawaii.rs` cone/plane limits & shared `EnvironmentWind`, `--secondary xpbd`) using **ThreadFit `0.4.0-rc.6`** (MIT code ref only, exclude `ac03/sample/`) and **KawaiiPhysics** (MIT ref only) as design references (open: Yura XPBD probes); Elnath `soft_tissue.rs` (nine springs on the CPU, garment coupling across 17 Yura meshes, and deformation in the `Silk` vertex shader, with a CPU path for other materials, plus LOD gating and sleep; current).
- **Shading & World:** **`Silk`** (`silk.wesl`/`silk.rs`/`mask.wesl` with shadows, guarded SSAO & `ContactShadows` with warm face protection, prepass, 3-Mode Style Switcher `Hybrid`/`Endfield`/`ZZZ` via `--render-style`/`F8`, dual-band Kajiya-Kay hair, `anisotropic_sheen`, GGX `sun_specular`/`lamp_specular` + specular AA, 41-material Yura mapping, Charlie cloth sheen, character rain wetness current; open: human review) for characters; the Victorian PBR world shader (`masonry.wesl`/`gleam.wgsl` as an `ExtendedMaterial` over the deterministic Victorian PBR sheets, puddles, GGX lamp specular, SSAO, `ContactShadows`, `FogVolume`; `world.wgsl`/`mist.wgsl`/`lantern.wgsl` for terrain and other painted scenery) for the world (current; open: lamp shadows, human review).
- **Face / Lip Sync:** VRM 1.0 expressions with blink/vowel/emotion arbitration and view-dependent lid/brow/cheek weights (`expression.rs`), `viseme::spectrum`, and `--voice-cues` playback (current; open: brow and cheek shapes on a bundled rig, human review); planned external offline `rhubarb-lip-sync` binary cue generation.
- **Physics / Netcode / DB / Economy / Localization:** `bevy_rapier3d 0.37.0` authoritative movement/collision/hitbox/sight, `action_fsm.rs` (solo practice), `ik.rs` (zero-alloc two-bone IK; open: `locomotion.rs` wiring), `Lightyear 0.31.0` + `bevy_replicon 0.45.11`, durable token revocation that closes active connections, the loopback HTTP login service (`login_service.rs`), `wan_load_stress.rs`, the `race_model_check.rs` and `deterministic_race_invariants.rs` searches, `PgStore`/`--pg-schema`, `Fluent Rust`, `npc_memory.rs`, `market.rs::OrderBook`, `biome.rs` + `constraints.rs`, `npc_llm.rs` + `tools/npc_llm_replay.py`, `tools/patch_vrm_metadata.py`, and `tools/economy_sim.py` / `tools/economy_report.py` forecasts with optional `marimo` + `plotly` exports (current); planned live PostgreSQL 18.7 runs, TLS and accounts for login, and a test-only `Stateright` + `Proptest` trial.
- **Every new slice MUST pass both a Performance Pass and a Good Coding Practices Pass** (see [docs/TOOL_RULESET.md §3](docs/TOOL_RULESET.md#3-mandatory-per-slice-gates-every-new-build), with `N/A` + reason allowed for non-runtime docs slices) plus independent blind review on the exact HEAD before rollup.

Use the [Elnath backlog and reference tracker](docs/BACKLOG.md) for the current milestone, queued work and bookmarked techniques. Keep implementation status in the indexes consistent with that backlog.

Check the relevant rows in the [OSS reference sheet](OSS_LANDSCAPE.md#first-slice-adoption-shortlist) and [adoption matrix](OSS_LANDSCAPE.md#adoption-matrix) before adding a dependency, asset, or parallel implementation. Search the current source and lockfile first. Follow [SPEC.md](SPEC.md) for the engine and licensing constraints and [CORE_LOOP.md](CORE_LOOP.md) for the playable fixture. [MECHANICS_LOCK.md](MECHANICS_LOCK.md) records proposals, locked decisions and open decisions.

## Change requirements

- Keep one simulation authority. Both front ends submit semantic intents through the journal. Keep rendering, device input and presentation time out of replay.
- Preserve terminal and desktop save compatibility. Verify both directions for changes that affect commands, content, receipts or replay.
- **Continuous index freshness (Mandatory):** Always keep [docs/ARCHITECTURE_MAP.md](docs/ARCHITECTURE_MAP.md) and [docs/FEATURE_CATALOG.md](docs/FEATURE_CATALOG.md) (plus [docs/SYSTEMS.md](docs/SYSTEMS.md) and [docs/BACKLOG.md](docs/BACKLOG.md)) continuously up to date on every change and every merge. Never land or hand off code without updating the feature catalog and regenerating/verifying the architecture map (`python -I -B tools/generate_architecture_map.py --check`).
- Update the feature and systems lists with affected callers, evidence, limitations and reference decisions in the same change. Mark a feature **Live & Wired** only when a player can use it through the named caller and a check exercises the behavior.
- Regenerate the architecture map with `python -I -B tools/generate_architecture_map.py`. Run `python -I -B tools/generate_architecture_map.py --check` before handoff. Review the flow diagram when changing ownership or call paths.
- Write each PR's or slice's verification evidence to its own `docs/evidence/YYYY-MM-DD-<slug>.md` in the [evidence format](docs/evidence/README.md). Do not add runs to the evidence section of `docs/FEATURE_CATALOG.md`.
- Ship parallel waves as rollup-only PRs. Review each slice locally on its own branch, merge the accepted slices with [`tools/rollup_merge.py`](docs/SYSTEMS.md#rollup-merges), check the combined head and open one PR for the wave. Do not open a PR per slice.
- Run the [checks](README.md#saves-and-checks) relevant to the change. Report skipped checks and distinguish a hidden GPU run from a human playtest. Keep saves and captures outside version control.
- **Standing Elnath Authority (Maintainer, 2026-12-23 JST):** Full approval for Elnath (`AriJaeKim/Elnath`) to perform all project actions — including merging blind-reviewed green PRs to `main`, tagging/publishing GitHub Releases, adding vetted permissive MIT/Apache-2.0/CC0 dependencies, and running local/remote builds, tests, and cleanup — **except deleting the Elnath repository, deleting `main`, or destroying Elnath project data**. Still enforce strict SFW public-repo rules, blind review + green CI before merges, secret hygiene, and host RAM/CPU guardrails.
