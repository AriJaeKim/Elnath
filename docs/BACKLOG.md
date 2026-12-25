# Elnath Backlog & Reference Tracker

Owned and prioritized in this repository. All external references follow [SPEC.md](../SPEC.md) license boundaries (permissive `MIT` / `Apache-2.0` / `CC0` for shipped code and assets; copyleft or non-commercial projects are study/R&D-only).

## Core Pillars
1. **Continuously Growing Procedural 3D World:** Everything—terrain, biomes, settlements, structures, foliage, wildlife, and routes—is procedurally generated in a continuous 3D anime cel-shaded world (`Bevy` / `wgpu`). **Art Direction Target:** *Zenless Zone Zero* first, followed by other HoYoverse titles (*Genshin Impact*, *Honkai: Star Rail*) — crisp cel shadow cutoffs, SDF face shadows, angel-ring hair speculars, punchy colored rim lights, distance-scaled silhouette outlines, expressive animation/secondary motion, and bold graphic HUD styling. **Fidelity Benchmark (project-wide):** *Silver Palace* (UE5 high-detail Victorian-anime action RPG) alongside ZZZ / HoYoverse, for fidelity and detailing as defined in [SPEC.md](../SPEC.md#visual-fidelity-target). Reference only; all work stays clean-room, MIT / Apache-2.0 / CC0 and SFW.
2. **Living, Breathing AI People:** No authored main storyline required; every NPC has an individual personality, personal background, persistent memory, and motivating reason to live and act in the world. **World & Progression Inspiration:** *Overgeared* (crafting/smithing mastery, maker-history provenance, reputation through creation), *Sword Art Online* (shared discovery, embodied VR/flat-screen presence, skill mastery through practice), *Shangri-La Frontier* (high-skill combat feel, emergent unique scenarios, expressive living NPCs), *Log Horizon* (autonomous NPCs, guild infrastructure, real-world economy/politics), *The Legendary Moonlight Sculptor* (non-combat creative mastery shaping the world), *Infinite Dendrogram* (NPCs as real living people with permanent consequences), and *Only Sense Online* (crafting, alchemy, cooking, and logistics as first-class playstyles).
3. **Comprehensive OSS Reuse:** Adopt proven permissive open-source crates, pipelines, and game-feel/game-design references across every layer (worldgen, 3D geometry/foliage, VRM/rigging/cel-shading, physics/feel, NPC life-sim, networking, audio, headless QA) rather than hand-rolling solved problems.
4. **Foundations First & Near-Zero Hosting Overhead:** Lock the real OSS-backed architecture for mechanics, graphics, performance, and scalability from day 1 so every slice compounds toward massive long-term scale with minimal server cost. Run the authoritative fixed-tick simulation at **60 Hz** on lean CPU-only Rust (client-side frame interpolation for 60–144+ Hz flat-screen and 90–120 Hz VR; all AAA rendering, GPU cloth/hair, and optional local NPC LLM inference run client-side; deterministic region seeds + delta-only persistence + AOI cells + dormant region abstraction keep hosting overhead near zero and self-hostable).

---

## Integrated desktop and zone

The playable desktop uses Atlas for solo play and connects to a loopback Atlas server. Both modes use the same controls. The terminal still runs the separate flooded-road fixture. See the [feature catalog](FEATURE_CATALOG.md) for caller and test evidence.

- The default player avatar is Yura. Residents and other online players wear the layered traveler. The renderer combines both rigs, painted sheets, expression weights and spring response. Check visual seams and speech timing with a human player before judging fidelity.
- While the editor is open, U selects the previous row. The cottage recipe test verifies that navigation preserves the tonic and closing the panel restores the use action.
- Protocol 10 freezes the Gate 0B contract (`rules_digest` in handshake `user_data` and `ZoneStamp`, `OwnerState.disciplines`, `Item` `purity`/`craft_stamp`, six stubbed one-shot `RegionIntent` variants with per-sequence clamping). Protocol 9 and older builds are refused; reissue their tokens.
- Protocol 9 changes the `Buy` payment from one raw slot to three. Protocol 8 and older builds are refused. Reissue their tokens.
- Protocol 8 numbered submissions per seat across reconnects, so a resent `Gift` cannot run twice. A server with `--save` keeps the numbers across restarts in `<save>.seats`. Messages and the atlas save were unchanged.
- Protocol 7 adds the market `Barter` and `Buy` intents and the timed barter task.
- Protocol 6 adds the bridge board, expedition actions and private supplies with the last operation ID. No shipped client sends expedition actions yet. The 66-byte seat token layout stays the same. Reissue older tokens and upgrade both peers. On a crossing the client rebuilds prediction and drops old interpolation samples. Session reuse beyond seat tokens, account identity and wider network conditions remain open.

### Atmosphere and sound

- [x] Follow the desktop traveler with petals and pollen or rain. Replace effects on Atlas crossings. Fade plaza and forge lanterns at dusk and light painted surfaces and bundled characters.
- [x] Generate local PCM for movement, completed work, commissions and weather. M toggles sound and updates the controls strip. Keep capture mode silent and verify replay separately.
- [x] Synthesize surface-aware procedural footsteps (`DryCobble`, `WetCobble`, `MeadowGrass`, `TimberPorch`), roof-muffled rain (`RainMuffled` + `shelter_factor` under eaves/porches), and dusk/night nocturnal ambience (`Nocturne`) at startup with zero hot-path allocations. See the [evidence](evidence/2026-12-25-sp-l6-surface-spatial-audio.md).
- [x] Generate dodge, light strike, heavy strike, guard and tea clips. Fade the loops between all four weathers and on M without a volume jump.
- [x] Sway trees, bushes, plaza and forge lanterns and street banners with the weather wind and the F7 preview. Hang the plaza and forge lanterns from an arm. Keep every pose bounded, at rest in calm air and out of replay.
- [ ] Playtest the sway in calm, breeze and gale. Measure frame time with 808 swaying entities. Consider separate branch motion, moving porch lanterns, and F7 for meadow grass, petals, rain and the wind sound.
- [x] Ease sun, fog, ambient, rim and distant haze between weathers over 1.8 s. Stop writing once settled. Keep hidden captures immediate and replay unchanged.
- [x] Ease rain streaks, pollen, petals and wet paving on the same 1.8 s. Keep hidden captures immediate and replay unchanged.
- [ ] Playtest the weather change with the sound crossfade. Decide whether changes of the hour should ease too. Measure frame time while every world material updates.
- [x] Write the strike and guard cues from the solo practice dummy.
- [x] Drink tea in solo play with T. The traveler raises a cup, the steam rises and the cup clinks once per sip. Any move, jump, dodge or action key ends it on the same frame.
- [ ] Replicate the tea break in connected play. Bend the traveler's sleeve cleanly at the raised elbow and close the fingers on the cup handle.
- [ ] Write the strike and guard cues from region-actor combat. Dodge plays on Shift in solo play. Connected play needs replicated dodge state.
- [ ] Playtest foot contact, the five action cues and the weather crossfade on speakers and headphones. Inspect rain under roofs, lantern placement during travel and lighting on external rigs. Check connected work cues across delayed snapshots.

### Break Mechanics Round 2

- [x] Restore a two-border trip with a filled order, both active boosts and Masterwork and Legendary pottery. Reject duplicate retained receipts and inconsistent completion markers.
- [x] Exercise both connected clients across three protocol 7 crossings under packet loss and reordering. Verify same-ID reconnect with a dose and an open order, convergence, replay and telemetry. Reject a stale progress update within one hold.
- [x] Exercise rapid K panel edits, speech, jump recovery, direction changes and spring response together in the CPU scene. Ignore an unavailable resident slot during fitting.
- [ ] Check live speech timing and clothing through turns and landings with a human player. Measure WAN recovery separately from the deterministic link test.

## Active Milestone: M0 — Playable Valley Vertical Slice

- [x] **3D Desktop Client (`crates/elnath_client`, `cargo run --locked -p elnath_client`)**
  - Native Rust Bevy `0.20.1` desktop binary in `crates/elnath_client` reusing the authoritative `Atlas` / `Simulation` in `crates/elnath_sim` and `elnath_net` (solo and connected modes; terminal `elnath` keeps its separate flooded-road `Journal`).
  - Stylized 3D valley, readable controls, 0-alloc steady-state HUD (`HudCache`), `--help`/`--version` exit 0, 64 KiB `--profile` cap, horizon/impostor steady-state culling, customizer, avatars, and hidden Vulkan smoke / `--qa-suite` / `--qa-holdout` / `--motion-qa` / `--render-qa` checks.
  - [ ] Human playtest and bidirectional save convergence with the terminal flooded-road client remain open.
- [x] **CI & Security Hygiene (workflow configuration)**
  - Check formatting, headless Clippy and tests, the architecture map, standard-library Python tests and OSV on `Cargo.lock` for every push and PR.
  - Run CodeQL on PRs to `main`. Run CodeQL and OpenSSF Scorecard on pushes to `main` and weekly. Also run Scorecard on branch protection changes.
  - [ ] Verify the first hosted [security runs](SYSTEMS.md#gates) and their code scanning uploads. Local validation covered workflow syntax and action pins.
- [x] **Rollup Conflict Prevention**
  - Each slice writes its own [evidence file](evidence/README.md). Parallel waves ship as one rollup PR.
  - `tools/rollup_merge.py` merges slice branches, rebuilds the architecture map when only it conflicts and stops on any other conflict. See [rollup merges](SYSTEMS.md#rollup-merges).
  - [ ] Use it for the next rollup wave. Try it in Orbis with its own config.
- [x] **Deterministic Replay & Race Verification (bounded M0 tests)**
  - `two_actor_commit_crash_and_retry` exercises `Game::submit` and `Game::retry` across 125 states. `shortest_counterexample_for_mutating_retry` pins the first failing breadth-first trace.
  - `seeded_journals_match_full_and_checkpoint_replays` compares `Atlas::digest` across four seeds, repeated generation, `elnath_net::replay` and 16 mid-run restores.
  - `race_model_check.rs` in `elnath_net` explores every delivery order with at most one repeat and one authority crash, or one client-link disconnect for region trades. Seven two-actor races and a resent gift reach 46,321 states. Four tests pin the shortest failing trace.
  - [x] `race_model_check.rs` also restarts the whole server from its save. Both links drop, and the village and the seat numbers go back to the last checkpoint together. Six more searches reach 23,610 states across the commission, market and craft races. Two more tests remove the seat file, or restore numbers newer than the atlas, and pin the failing trace. It does not model a checkpoint or restart in the middle of a hold. The next item does.
  - [x] `deterministic_race_invariants.rs` in `elnath_sim` restarts the world at any tick of two gathers, a craft beside a gather and a border crossing. It also carries one crate from two claims in one tick to one credit. Five searches reach 12,949 states. Eight seeded sequences of 40 steps check goods, credit and digests, and a failure shrinks to a minimal sequence. Three harness faults pin their traces. The full four-request crate race (86,749 states) is ignored by default. Run it with `cargo test --release -p elnath_sim --test deterministic_race_invariants -- --ignored`.
  - `two_actor_replay.rs` in `elnath_net` runs `Simulation` and `Atlas` on 24 seeds of 600 ticks each. A replay with saves and restores at 366 seeded ticks matches the unsplit run byte for byte.
  - [x] A `Gift` resent after a reconnect under its old number gives one item. Protocol 8 keeps the number per seat, and `a_commission_is_filled_once_and_a_resent_gift_gives_once` covers every delivery order with one repeat and one disconnect.
  - [x] Seat sequence numbers survive server restarts, so a region intent resent under its old number stays one action. See the M2 entry below. A blind new submission is still a second gift, which `a_gift_submitted_again_under_a_new_number_gives_twice` pins.
  - `terminal_and_journal_resume_each_others_commits` and `one_seat_solo_server_solo_preserves_digest` cover the separate journal and Atlas formats. Database crash durability remains open. See [mechanics regressions](FEATURE_CATALOG.md#mechanics-regressions).

---

## Planning Gate (M0 → M3)

- [x] Gate 0A split region internals under `crates/elnath_sim/src/simulation/` and moved practice transitions to `elnath_sim::action_fsm`. MECHANICS_LOCK section 4 protects settlements, workshops, stalls and bridge repair. Frontier PvE and consensual PvP with impact checks remain design only.
- [x] Gate 0B froze the P1-A..D runtime contract: pinned `proptest =1.12.0` workspace dev-dep, added validated `elnath_core::RulesRegistry` + BLAKE3 `rules_digest` (4 core disciplines + `Hairstyling` data-only proof, 2 Tier-1 + 1 Tier-2 classes, 4 recipes, 7 skill primitives), bounded `Disciplines` separate from legacy `Skills`, `Item` `purity` (`0..=100`) and versioned `CraftStamp`, atomic `Crafter` stamina guards, six stubbed one-shot `RegionIntent` variants (`NotYetImplemented` + per-sequence clamping), and Protocol 10 (`0x454C_4E41_5448_000A`) handshake `rules_digest` verification while preserving byte-identical `248fc13` legacy saves. See [evidence](evidence/2026-12-25-gate-0b-contract-freeze.md).

Each area requires a supported path or bounded experiment with pass/fail evidence and an explicit fallback:

| Area | Gate Requirement |
|---|---|
| **Build & Replay** | Pinned CPU-only Rust dependency set, CI target, one-seed completion, snapshot/restore, and repeated canonical digest test. |
| **Persistence** | Local fixture passes the [receipt, crate race and crash-retry checks](FEATURE_CATALOG.md#transactional-repair-fixture). Keep the expedition journal and Atlas files for play until the PostgreSQL adapter passes the same checks and a live restart. |
| **Networking** | Two-client reconnect test on `Lightyear 0.31.0` + `bevy_replicon 0.45.11`, clear authority boundary (no client-predicted repair/rewards), tick time & bandwidth instrumentation. |
| **Content & NPCs** | CPU experiment implemented. Core `content::tests` checks typed v1 JSON, references, reachability and version rejection. Sim `content_ir::tests` checks the pack that adds authored goals and greeting IDs per personality. Sim `tests/npc_replay.rs` checks recorded goals, digest parity and counted authored fallback. Asset-pipeline JSON export, runtime content loading and external model decisions remain open. |
| **Client & XR** | Desktop vertical slice verified. The isolated schema 1 XR bridge has 12 headless tests covering validation, replay, saves and per-actor snap turns that consume no simulation tick. Keep desktop input as the fallback. Defer live OpenXR hardware integration until Bevy 0.20 / wgpu 30 support lands (`bevy_mod_openxr` 0.6.0 targets Bevy 0.19 / wgpu 29). Stereo rendering and tracked interaction remain unverified. |
| **License and asset provenance audit** | [Automated checks](SYSTEMS.md#license-and-asset-provenance) passed locally for 884 packages and 42 files. CI checks declarations and hashes. Keep Lightyear's optional `leafwing` feature off. Block unapproved dependencies and assets until reviewed or replaced. Review authorship and notices before distribution. |

---

## Next Milestones

### M1 — Stylized Anime Presence, Character Pipeline & Headless QA
- [ ] **Silver Palace fidelity pass** ([target](../SPEC.md#visual-fidelity-target)). Review each item in motion and at portrait and chase distances.
  - [x] Lay the lighting foundation (PR 1). Share the Silk vertex fit across the main, prepass and shadow passes. Shade faces and hair from the sun's shadow map without a hard line. Fade characters into the terrain haze. Switch to AgX and SMAA with MSAA off, and to three cascades ending at 60 m. Add Night/Rain to `--qa-suite`. `--render-qa` measured p95 of at most 6.51 ms at 1080p on an RTX 2080 Ti and a 37.9% drop in body luminance in shade. See the [evidence run](FEATURE_CATALOG.md#evidence-run). Hidden GPU runs only.
    - [ ] Review the new light, tone mapping and shaded faces in motion with a human playtest.
    - [x] Enable the depth and normal prepass on the chase camera together with SSAO and contact shadows (PR 2B).
    - [ ] Time a crowded street and more avatars. The baseline covers one plaza view.
    - [ ] Find why one local avatar's hair tips sometimes settle 1/255 apart while the clock is held.
    - [x] Find why Yura's stills differ by up to 92 pixels while the clock is held. Her skin weights were rewritten on every frame. All 14 hidden GPU tests now pass on an RTX 2080 Ti, with longer time limits for debug builds. See the [Rollup H evidence](evidence/2026-12-24-rollup-h.md).
    - [x] Fix the near-black grass blades beside houses under Dusk/Rain and Night/Rain. Two-band rounding in `bevy_grass` turned shaded blades black. `toon_bands` is now 0.
  - [ ] Refine the facial silhouette, eyes, nose, mouth, hands and feet.
  - [ ] Re-do face and clothing textures. Add piping, lace, embroidery, seams and hardware.
    - [x] Separate wool, velvet, cotton, silk, lace, leather and metal responses in the shader, with lamp highlights, rain and a warning for unknown names. Hidden Vulkan captures of one local avatar. See the [evidence](evidence/2026-12-24-silver-palace-yura-materials.md).
    - [ ] Review hair, leather and lace for shimmer in motion with a human playtest.
  - [x] Add sheer tights by denier with Fresnel skin show-through (`silk.rs` `TIGHTS` / `silk.wesl` on the default avatar Yura and local avatars; [evidence](evidence/2026-12-24-silver-palace-yura-materials.md); human motion review open).
  - [ ] Weight cloth, hair and ribbon motion.
    - [x] Order the procedural jacket and scarf over the skirt, let still panels sleep and hold the drape for far cameras. CPU sweeps only.
    - [x] Keep coat, apron and skirt spring chains off the thighs and pelvis under `--secondary xpbd`. Synthetic rigs, plus Yura's apron and suit-hem chains in the hidden XPBD motion run.
    - [ ] Check both on a dressed avatar with real coat chains, and review Yura's apron and suit hem under XPBD in a human playtest.
    - [x] Order the procedural sleeve over the jacket, scarf and skirt. CPU sweeps only.
    - [x] Let stock spring chains sleep at rest and hold the rest pose for far cameras.
    - [x] Let the player's `--secondary xpbd` chains sleep at rest and hold the rest pose for far cameras (`> 11 m`, disabled during captures) with zero per-frame heap allocations once warm, and skip sleeping/far cloth GPU uploads and CPU-path soft-tissue uploads on far LODs. See the [evidence](evidence/2026-12-25-perf-l6-secondary-lod-sleep.md).
    - [ ] Run the GPU probe check on a dressed avatar with a sidecar. Neither shipped rig has one.
  - [ ] Raise atmosphere, lighting contrast, contact shadows and environment detail.
    - [x] PR 2A: generate [Victorian PBR sheets](../assets/textures/README.md#victorian-pbr-sheets) for cobble, brick, plaster, timber and slate. Opt-in `--silver-palace-detail`, `--seed`, `--all` and procedural `wrought_iron_brass` trim added in `tools/generate_victorian_pbr_textures.py` ([evidence](evidence/2026-12-25-sp-victorian-pbr-gen-polish.md)).
    - [x] PR 2B: wire the sheets into `ExtendedMaterial<StandardMaterial, _>` with tangents, mips and a repeating sampler. Add rain film, puddles, lamp highlights, specular antialiasing, SSAO, contact shadows and a sky reflection. [Evidence](evidence/2026-12-24-silver-palace-world-pbr-noir.md). Hidden GPU runs only.
    - [x] PR 3: retone sky, haze, foliage and stone to muted slate and amber, add glow around gas lamps and set the final AgX grade. Enhanced with micro-puddle breakup, cool Dusk/Night noir blue-slate crevice contrast, amber core-to-rim gaslamp falloff, and cottage/forge roof rain occlusion ([evidence](evidence/sp-l2-noir-atmosphere-and-horizon-perf.md)). Hidden GPU runs only.
    - [ ] Review wet streets, lamp glow and the new palette in motion with a human playtest.
    - [ ] Stop lamp light and highlights at walls. Lamps cast no shadow.
    - [x] Give Silk ambient occlusion and contact shadows with warm face protection, plus distance-gated head PCF and skip-when-unused sweep/portrait sampling (`silk.wesl`, [evidence](evidence/sp-l1-silk-ssao-and-perf.md)).
    - [ ] Line up cobble courses where road slabs meet the plaza.
    - [x] Add clean-room gray-clay prop/architecture detail linter (`tools/lint_architecture_detail.py`, [evidence](evidence/2026-12-25-qa-grayclay-detail-linter.md)) and clean-room Yura Face SDF / Iris HDMF map generator (`tools/generate_yura_face_maps.py`, [evidence](evidence/2026-12-25-sp-yura-face-sdf-iris-gen.md)).
    - [ ] Bake the generated Yura Face SDF & Iris HDMF maps into `assets/avatars/yura.vrm` and verify under Dawn/Midday/Dusk/Night Vulkan captures.
- [x] Add [offline layer contact lint](SYSTEMS.md#layer-contact-lint) for separate meshes. Mocked CLI tests pass. A run with an external Sculta binary and fitted assets remains open.
- [ ] **VRM 1.0 & Cel-Shading Pass (`bevy_vrm1 0.11.1`)**
  - [x] Make [Yura](../assets/avatars/README.md#yura) the default player avatar. `--avatar` still overrides her, and both traveler files stay. Hidden Vulkan smoke, `--qa-suite`, `--qa-holdout` and stock and XPBD motion QA cover her. A human playtest remains open.
    - [x] Export or patch Yura with MIT and explicit permission fields in the VRM metadata. `tools/patch_vrm_metadata.py` (`--check`, `--apply-mit --out`) validated and stamped `assets/avatars/yura.vrm` in Rollup K while preserving the BIN chunk byte-for-byte (`0d3faa5c...`; see [Rollup K evidence](evidence/2026-12-25-rollup-k.md)).
    - [x] Hide or mark the K rows that do nothing on the current avatar (`RigCaps` unions `PlayerRig` + `--overlay` roots, dimming unsupported rows with `"-     --"` and ignoring `J`/`L` edits; see [evidence](evidence/fix-l3-hud-perf-cli-help-customizer.md)). Adding body morphs and layers to Yura remains open.
    - [x] Measure frame time with Yura and give dense avatars distance tiers. She draws 867,696 triangles up close, 217,560 from 16 m and 72,281 from 34 m. The traveler draws 74,816, 26,435 and 13,188. See the [evidence](evidence/2026-12-25-perf-mesh-lod.md).
    - [x] Stop the soft-tissue uploads of parts on the CPU path while a far tier shows (`soft_tissue.rs` LOD distance hysteresis + `Mesh3d` tier-swap neutral restore & sleep skip; [evidence](evidence/2026-12-25-perf-l6-secondary-lod-sleep.md)).
    - [ ] Set a triangle budget for new avatars. Review the tier changes in a human playtest. Run `tools/optimize_meshes.py --optimize` with a real `gltfpack`.
    - [ ] Sample the back of Yura's head in the scalp check. It uses the body skin material.
    - [ ] Check the hand poses and the tea cup on Yura by eye.
  - [x] Render the [original MIT avatar](../assets/avatars/README.md) and idle clip in the region preview with Silk outlines and `bevy_vrm1` spring bones and look-at. Hidden Vulkan smoke covers initialization and playback. Human motion review remains open.
  - [x] Route opaque skinned `--avatar` MToon parts through Silk and skinned ink hulls. Respect outline exclusions, world width and vertex alpha. Shade eyes, garments and faces with optional cheek fields. Drive blinks through imported VRM bindings. Ground stance feet and their contact shadows on rendered paving. Hidden Vulkan smoke covers the traveler with and without face maps. Review the new shading and foot placement on external rigs.
  - [x] Shade the Region v2 preview with stepped sunlight, tinted shadows, rim accents, haze, layered mountain skies and animated water. Share procedural canopy and meadow meshes. The hidden capture covers the plaza. Interactive camera and coastal review remain open.
  - [x] Paint the village, water, leaf cards and traveler. Display nearby profiles and the shared clock on angled HUD plates. Hidden Vulkan capture covers the plaza. Human motion review remains open.
  - [x] Fit the courier rig, shade it with a head-local face sweep, eye reflections, strand highlights and distance-scaled outlines. Render wind grass and HDR bloom in the region. Hidden Vulkan capture checks materials and blade counts. Human review of movement, grass contact and silhouettes in varied weather remains open.
  - [x] Route local PCM and solo resident replies through five VRM vowel weights. Animate blinks and mood on the public traveler. Check the warmer face sweep, hair ring, eyes and tinted outlines in hidden plaza and speaking portrait captures.
  - [x] Drive traveler vowels from optional `--voice-cues` JSON beside `--voice-pcm`. [DanielSWolf/rhubarb-lip-sync](https://github.com/DanielSWolf/rhubarb-lip-sync) (MIT) runs offline as an external CLI with no runtime dependency. CPU tests cover the shape table, smoothness, rejection, spectrum fallback and an unchanged replay digest. The generator has mocked coverage.
  - [ ] Generate cues with the external binary and compare playback against the same recording without cues. Check pauses and rapid consonants with a listener.
  - [x] Compare all 12 `--qa-suite` stills on the layered traveler. Drive rim color from time and weather, soften the face sweep, separate upper-eye and hair highlights, and taper outlines toward plaza distance. Hold the player's eyes open for this sweep only.
  - [x] Sculpt both public faces, seat the eyes in the sockets and blend cheek normals. Use the bridge and underside to shape the two-channel face shadow. Check exported geometry and the layered traveler under Dawn, Midday and Dusk/Rain.
  - [x] Arbitrate blinks, vowels and emotions before the VRM expression pass, and limit eye rotation on bone look-at rigs. CPU tests cover each pair, invalid weights, authored overrides and replay.
  - [x] Correct the lids, and optional brow and cheek shapes, for the camera's angle to the face. CPU tests cover bounds, symmetry, blinks, emotions and rigs without the shapes. See the [run](evidence/m1-hands-face-gestures-wiring.md).
  - [ ] Author `viewBrowLeft`, `viewBrowRight`, `viewCheekLeft` and `viewCheekRight` on Yura and tune all view weights by eye.
  - [ ] Review arbitrated faces and gaze limits on an external VRM with all five emotions. Tune the mouth shares and eye limits by eye.
  - [ ] Review lip timing with varied speakers and inspect blinks, profile outlines and the face sweep in motion. Live microphone input, voiced NPC playback and networked speech remain open.
  - [x] Add the K character editor, v1 JSON profiles, stable resident variation, separate jacket, scarf and headgear primitives, and per-instance spring and color controls. Check the hidden Vulkan scene and fixed-tick replay.
  - [x] Add full, bust, face and back camera views to the K editor, with buttons, keys 1–4 and a 0.32 s ease. The gameplay camera returns when K closes. Replay and capture modes are unchanged.
  - [ ] Playtest the K camera views: framing on external rigs, ease timing and walking while K is open. Keep residents and props from blocking a view. Have a Japanese speaker review the romaji labels `ZENSHIN`, `BASUTO`, `KAO` and `USHIRO`.
  - [ ] Review layer seams, silhouette and spring response in motion across the slider range. Test a purpose-built matching overlay and named morphs on a second rig. Keep non-public assets outside Git.
  - [x] Add optional HDMF depth and corneal highlights to custom Silk irises using the existing MToon shift slot. Review mirrored eyes at profile angles on external rigs.
  - [x] Add Hybrid (default), Endfield and ZZZ shading for Silk characters with `--render-style` and F8. Draw ink outlines only in ZZZ. Check parsing, cycling, late rigs, regional and cloth materials, and replay.
  - [x] Give hair a ring that follows camera and sun, skin a warm terminator, and each surface its own rim, tuned per F8 style on bundled and custom rigs. Check bounds on the CPU and compare Dawn, Midday, Dusk/Rain and Night captures.
  - [ ] Review the hair ring in motion for shimmer, and its fade from the crown on hair whose `v` does not run root to tip. Capture external VRM hair without a shading shift map.
  - [ ] Review the three render styles in motion under each weather and time preset. Decide whether to save the choice in a client settings file and whether MToon overlays and cutouts should follow it.
  - [x] Separate cloth from hair and paint the jaw, fringe, iris fibers, locks, highlight mask, weave and seams. Check the regenerated sheets against the bundled VRM and inspect material bindings in hidden Vulkan.
  - [ ] Review the animated highlight, eyelid shadow, seam readability and aliasing at portrait and chase distances in multiple lighting conditions.
  - [x] Add a [prop and avatar check](SYSTEMS.md#prop-and-avatar-validation) that also runs Khronos `glTF-Validator` when it is installed.
  - [x] Repair the 46 zero-length normals in mesh 64 of `yura.vrm` in place. The built-in check no longer reports them.
  - [ ] Run `glTF-Validator` on the repaired `yura.vrm`, then decide whether CI should install it. Fix the normals in the Blender source too, or the next export brings them back.
- [ ] **Flesh, muscle and cloth deformation ([NeDO](https://github.com/zhojyu/nedo))**
  - [x] Drive VRM ribbon and ponytail springs from pose velocity, acceleration, vertical impacts and turns. Add breathing and compression on the bundled chest. Verify bounded recovery, restored joint settings and unchanged replay.
  - [x] Validate VRMC_springBone 1.0 against each initialized rig and record a hidden Vulkan stock baseline with independent solo replay. In `traveler-layered.vrm`, joints 19→20 drive the ribbon and 21→22 drive the ponytail. The scarf follows chest and neck skinning. Yura has 23 chains and 20 colliders, checked by the same hidden runs.
  - [x] Compare opt-in `--secondary xpbd` with stock. Exercise skipped joints, center space, sphere and rotating capsule contacts, inherited shear, frame hitches, clock resets, stock handoff, fitted lengths during breathing, radial sweeps, tilting shafts, small initial overlaps and exhausted sweep budgets, partial failure reports and replay.
  - [x] Bake the nine regional masks after seam splitting, validate v1 sidecars and test opt-in eight-point cages with calibrated sag, mirrored anchor pulses and GPU skin probes. Keep stock as default.
  - [x] Load `_SOFT_*` vertex masks and move nine independent 60 Hz springs on the CPU before skinning. Keep avatars without masks unchanged. Check impulses, turns, limits, pops, exact rest and sparse writeback, and record one local avatar on Vulkan. See the [measurements](FEATURE_CATALOG.md#evidence-run).
  - [x] Carry mask weights to garments within 28 mm, normalize faint masks and set hard surface limits per region. Check hashed lookup, following, excluded meshes, layer order, display rates and same-frame uploads. See the [evidence](evidence/2026-12-24-soft-tissue-garment-coupling.md).
  - [x] Raise the `--motion-qa` limit in `smoke.rs` to 600 s in debug builds. An RTX 2080 Ti debug build timed out at 300 s near tick 1,100 of 1,320. Release builds keep 300 s.
  - [x] Move soft tissue in the `Silk` vertex shader from baked weights and one 144-byte buffer. Keep the CPU path for other materials. Check the shader against the CPU path in millimetres and in pixels. Stop `avatar::normalize_skins` from rewriting every skinned mesh of an avatar on each frame. See the [evidence](evidence/2026-12-24-perf-gpu-soft-tissue-culling.md).
  - [x] Measure Bevy's `OcclusionCulling` and look for props to cut with `VisibilityRange`. Neither is enabled: the prepass that culling needs costs more than it saves here, and a cut prop would visibly pop. Measure again when a region is larger or denser. See the [evidence](evidence/2026-12-24-perf-gpu-soft-tissue-culling.md).
  - [ ] Review the mask-driven motion by eye, with a sprint. Couple it to garment contact and recompute normals if shading looks flat. Find why the local dressed avatar failed the XPBD probe check on the parent of the garment change.
  - [ ] Seed idle breathing and facial timing from a stable avatar key. `secondary::breathe` and `Performance::new` use the entity id, so spawning one unrelated entity at startup shifts every avatar capture.
  - [x] Verify left/right parity for lateral, vertical, forward and breathing targets. Keep regional surfaces connected to Studio and rim lighting, restore the source on reinitialization and check shared probes.
  - [x] Add sampled regional contacts, pose-driven cage targets, opt-in procedural panels and a paired 60 Hz capture comparison.
  - [x] Check grazing sphere sweeps, opposite mask isolation and mirrored correctives. Apply Studio colors and visibility to procedural panels and verify both sidecar digests in paired captures.
  - [x] Normalize retained avatar weights, fit procedural panels at rest, check face clearance during stride and landing, and add fixed-step wind, cone, plane and torso limits to player chains. Keep stock as the rollback. Verify 144 Hz display clearance, mid-kick resets, joint cone and plane intersection, and head/neck contact scope.
  - [ ] Verify dense surface and garment separation, authored corrective channels and garment remapping. Compare matching poses at 30, 60 and 120 Hz and review silhouettes in motion.
  - [ ] Review residual overlap on interacting colliders, benchmark before changing defaults and keep explicit scarf cloth mapping separate.
  - [x] Blend VRM idle, walk and run from the player's and residents' motion. Bank into turns, tuck airborne and damp landings. Sample slopes under both shoes. Check solo gather, craft, greet and gift poses, replay equality and bundled humanoid bindings in the 12-shot suite.
  - [x] Remove the knee kink at each support change and the one-frame landing snap. CPU tests limit joint speed and its change per frame in the walk and run loops, at 1 to 4.5 m/s on flat and 25% grades, and through jumps at 16 stride phases. See the [measurements](FEATURE_CATALOG.md#evidence-run).
  - [x] Smooth takeoff, and keep the soles on the slope while a landing recovers. See the [measurements](FEATURE_CATALOG.md#evidence-run).
  - [x] Measure stance foot slide over 48 stride phases and reduce it. On flat ground a rested start to a run fell from 219.4 to 149.1 mm per metre, a stop from 207.4 to 156.8, and a synthetic start from zero speed at any phase from 219.4 to 209.4. Releasing the key for 1, 3, 5 and 8 ticks during a run fell from 89.3, 130.3, 172.6 and 224.2 to 86.3, 115.1, 146.9 and 185.2. See the [measurements](FEATURE_CATALOG.md#evidence-run).
  - [x] Port the coordinated stride of [Ajian Motion](https://github.com/Ajian-Motion/ajian-motion) (MIT): counter-rotating trunk and arms, weight shift, foot roll and the run's bounce. On flat ground a steady run fell from 75.4 to 16.4 mm of foot slide per metre, a rested start from 149.1 to 109.9 and a stop from 156.8 to 81.0. Yura's steady run fell from 78.0 to 25.6. See the [evidence](evidence/2026-12-24-ajian-procedural-locomotion.md).
  - [ ] Smooth the trunk lean when the key is released for one tick at a run. It changes by 16.8 rad/s in one frame, because `gait.lean` takes the acceleration as an impulse. It was 16.6 before the port.
  - [ ] Bend Yura's toe bones in the push-off. Soles are stiff today, and Aster has no toe bones. Check the 3 m/s jog, which still vaults about 3 cm like a walk.
  - [ ] Review the new stride, starts, stops, takeoff and landing on both bundled rigs by eye, and listen to the footsteps after a stop. Lower the slide of a rested start (109.9 mm per metre) and of a key release of 5 to 16 ticks. Re-run the paired cloth and tissue captures, which follow the changed leg motion. Check the pelvis lag at a running takeoff.
  - [x] Pilot three [Handcraft](https://github.com/kevintngo/handcraft) (MIT) gestures on both wrists and optional VRM fingers. Check solo pickup and hold against replay, craft and social samples, and both [exported rigs](../assets/avatars/README.md#hand-poses).
  - [x] Add relaxed, grip, open and fist presets with separate left and right masks. Check joint limits, frame-rate independence, thumb clearance on both public rigs and replay equality on the CPU.
  - [ ] Inspect finger clearance, grip timing and release on both public rigs and an external avatar in motion. Check connected owner gestures. Draw the gathered bundle and the forged tool in the hands. The grip points and the carry exist, the meshes do not.
  - [x] Port four coordinated full-body gestures from Ajian Motion's MIT composer to `ajian_gestures.rs`. CPU tests limit joint speed and its change per frame, foot slip, balance, bad input and heap use. See the [systems list](SYSTEMS.md#humanoid-motion) and the [run](evidence/2026-12-25-ajian-coordinated-gestures.md).
  - [x] Play the gestures from `locomotion::pose` for greetings, gifts, gathering, crafting and tea, on rigs without chest or neck bones and on 25% grades, and release them when the actor moves, jumps or dodges. Keep a carried load in hand while walking. See the [run](evidence/m1-hands-face-gestures-wiring.md).
  - [ ] Review the gestures, their release, the carry and the cup grip by eye on both public rigs and in connected play.
  - [ ] Ariel to review the [Ajian Motion PR candidates](upstream/ajian-pr-candidates.md). None has been opened.
  - [ ] Measure foot drift and ankle clearance during turns and on uneven terrain. Straight starts and stops on flat and 25% grades are measured in `gait_continuity.rs`. Inspect connected gestures, a second standard VRM and extreme profile heights in motion. The lighting sweep freezes after gathering.
  - [ ] Review running, abrupt turns, jump landings and clipping on the moving rig. Compare ordinary skinning with soft-tissue contact at the palm and forearm during crate pickup, carrying and release. Test sleeve contact separately.
  - Check the upstream revision, weights and redistribution terms before a trial. Measure penetration, recovery after release, frame time and GPU memory on the same poses. Reject unstable motion or a changed replay digest. Keep ordinary skinning available.
  - Track Rust, WGSL and WebGPU implementations. See the [systems list](SYSTEMS.md#soft-tissue-and-cloth).
- [ ] **Headless CLI Visual/Audio QA Harness (Argus Layer)**
  - [x] Hidden Vulkan visual pass via `elnath_client --qa-suite DIR`. Two gathers on seed 42, tick 180, five views under four lighting presets, 20 checked PNGs and a JSON report with digest, clock, avatar and scene counts. The opt-in GPU test compares a separate CPU replay.
  - [x] **Live & Wired**. `elnath_client --qa-holdout DIR` checks isolated silhouettes and crown exposure at tick 180. Each run captures tune (±30°, ±60°) and holdout (±45°) together and reports separate verdicts. Yura's crown is judged by measured hair coverage and Aster's by pixel color. The hidden Vulkan tests check six distinct PNGs and an independent CPU replay for both. Rear and profile views and human review remain open.
  - [x] **Live & Wired**. `elnath_client --motion-qa DIR` ends with tune (±30°, ±60°) and withheld holdout (±45°) views, and checks joint pops, loop seams and scalp coverage. See [Systems](SYSTEMS.md).
  - [x] Smooth the knee kink at each support change and the arm and shin snap on landing, then tighten the leg and session limits in `motion_qa/continuity.rs`.
  - [x] Smooth starts and stops, then lower the session leg limit from 44 to 20 rad/s. A start to a run changes a leg by at most 14.1 rad/s per frame on flat ground, was 41.7. See the [measurements](FEATURE_CATALOG.md#evidence-run).
  - [x] Lower the graded leg limit in `gait_continuity.rs` from 21 to 20 rad/s to match the session limit.
  - [x] CPU inspection via `elnath_cli --inspect-builtin` and `--inspect-playtest plan.json`. Paginated hierarchy, filtered action receipts and independent BLAKE3 replay check for one region over at most 3600 ticks. See [plan format](../README.md#inspect-a-cpu-playtest) and `crates/elnath_net/tests/inspect_cli.rs`.
  - [x] **Live & Wired**. `--inspect-json FILE` on any capture mode writes a bounded client scene report: paginated ECS nodes, avatar, cloth, weather and clock state, filtered log events, and state and scene hashes. See [Systems](SYSTEMS.md#client-scene-inspection).
  - [x] Offline developer QA & release-hygiene tooling (`tools/`): `compare_qa_reports.py` (regression comparator across `--qa-suite`/`--qa-holdout`/`--render-qa`/`--motion-qa`), `audit_locales.py` (Fluent key/placeholder/select parity), `lint_hotpaths.py` (Rust hot-path/determinism/unbounded-read linter), `audit_shaders.py` (WGSL/WESL static linter), `audit_save_compat.py` (save/protocol schema pin auditor), and `package_playtest.py` (reproducible Windows playtest release packager).
  - [ ] Query a running client, so one session can read every page. Check cloth counters on a custom VRM with a regional table.
  - [ ] Async playtest jobs and progress polling, windowless rendering and video/audio capture. `Baylel-Games/susuki` and `CoplayDev/unity-mcp` remain design references.
- [ ] **Physics & Motion (`bevy_rapier3d 0.37.0`)**
  - 3D movement, collision, and hitboxes under a single physics owner.
  - [x] Hitbox and sight layer in `elnath_sim` (`hitbox.rs`, `Terrain::sight_line_clear`). Upright actor capsules match the movement capsule. `Simulation::query_actors_in_arc` and `Atlas::query_actors_in_arc` select capsules by reach, half-angle, vertical band and sight in integer millimetres. `has_line_of_sight` casts against terrain, region walls and buildings through the existing Rapier query world. No state, checkpoint or journal change.
  - [x] Greet, help and gift require a clear view as well as 2 m reach (`Out of sight`). Solo and server reach it through `Simulation::check`.
  - [x] Fix two movement defects found by the new checks. Grounded slides along a wall lost up to 12.5% of their speed: Rapier 0.36.1 dropped the rest of a sweep after a wall hit, and centres were quantized back into the controller skin. A sweep from a wall's end-face plane could enter the wall at speeds far above the cap. Region movement replays recorded before this change diverge. Save formats are unchanged.
  - [x] Resident-day tick about four times faster with the same digests: a bit-for-bit port of Rapier's capsule move, remembered resident steps and reused buffers. See the [tick evidence](evidence/2026-12-24-perf-sim-tick.md).
  - [ ] Region load and restore were not made faster. Most of that time is navigation baking and integrity hashing in `elnath_worldgen`.
  - [x] Headless stamina and directional dodge in `elnath_core` and `elnath_sim` (`RegionIntent::Dodge`). Checkpoint and Atlas schemas are unchanged, and a world without a dodge keeps its bytes and digest.
  - [x] Solo desktop dodge on Shift with a dash pose, the whoosh, translated refusals and a stamina bar.
  - [ ] Connected dodge: replicate dodge state and stamina with a `PROTOCOL_ID` bump first, then bind Shift in `online.rs`, add client prediction and show the bar, pose and cue.
  - [ ] Bind dodge in the terminal client.
  - [ ] Have a person review the solo dodge: dash pose, cue timing and bar legibility.
  - [ ] Settle two dodge values (product decision): 30 or 60 Hz ticks for the burst, and the stamina recovery rate. The code uses 60 Hz and 6 per tick.
  - [x] Headless strike outcomes in `hitbox.rs`: hit, miss, dodge evasion at offsets 2–7, guard over the front 180° (side-on inclusive), 3 and 6 tick hitstop, and a practice dummy with its own save. Region checkpoints and replay digests are unchanged.
  - [ ] Settle guard and hitstop values (product decision). The code uses a quarter of the damage and half the hitstop and flinch, 3 and 6 hitstop ticks and 9 and 18 flinch ticks.
  - [x] Solo practice dummy in the client: J light, N heavy, H dummy guard, 6/3/12 ticks, sight, one hit per activation, hitstop pose, cues and a readout. It is outside the journal and saves.
  - [ ] Playtest the practice dummy: strike timing, hitstop feel, arm pose on custom VRMs, and the three cues. Only stills have been checked.
  - [ ] Wire strikes between region actors and in connected play (M1/M2): an intent, checkpointed health, stamina cost and a `PROTOCOL_ID` bump. Decide whether actor capsules should push each other; today they are query hitboxes only.
  - [x] One explicit enum action state machine (`elnath_sim::action_fsm`) runs the solo practice attacker and dummy: strike, dodge, guard, hitstop, flinch and tea break. The strike and arm timing match the old rules on every tested tick. [Evidence](evidence/m1-two-bone-ik-and-action-fsm.md).
  - [x] CPU-tested two-bone IK for legs and arms, and foot placement on slopes with a pelvis drop (`ik.rs`). **Not wired**: no player can see it.
  - [ ] Rollup K: call `ik::foot_ground_ik` from `locomotion.rs`. Compare it with the current two-link solver on the `gait_continuity.rs` limits first, keep one solver, and pass the stance weight. Then have a person review the feet on slopes.
  - [ ] Reach props and the potter's bench with `ik::solve_two_bone_ik` for shoulder, elbow and wrist, and move the tea break arms (`tea::Arm::hold`) onto it.
  - [ ] Settle the recovery cancel windows (product decision). A dodge cancels all 12 recovery ticks, as it already did. A guard cancels from tick 6, but no key guards the traveler yet.
  - `statig` was not adopted: the machine is one `Copy` enum with no handler hierarchy to share. No ozz-animation code or binding was added.
- [x] **Localization & Dialogue (`Fluent Rust` trial)**
  - [x] Valley HUD, controls, solo E and G, and connected help and private news use embedded `en-US` and ASCII romaji `ja-JP`. The server selects one reply for the helping player. The HUD and VRM vowels share the localized line. Replay and quest logic consume no localized text.
  - [x] Translate the K customizer and the remaining refusals the desktop controls can reach. Lines missing from `ja-JP` read in English.
  - [x] Toggle a localized controls card with F1. It lists the solo-only keys in solo play only and closes for the K customizer.
  - [ ] Playtest the F1 card for legibility and have a Japanese speaker review its `ja-JP` romaji. Decide whether the HUD should mention F1, and whether the language needs a key instead of `--locale`.
  - [ ] Add refusal messages for barter, market and expedition when the desktop client gets those controls.
  - [ ] Bundle a font with native Japanese glyphs, check pronunciation and run a human timing and layout check in both modes.

### M2 — Authoritative Multiplayer & Durable World
- [ ] **One-Zone Multiplayer (`Lightyear 0.31.0` + `bevy_replicon 0.45.11`)**
  - Movement prediction, remote interpolation, AOI cells, and reconnect convergence on authoritative inventory and bridge state.
  - Landed (`crates/elnath_net`): headless 60 Hz zone server, two clients, AOI cells, owner-only inventory, reconnect to the same seat, digest and journal-replay convergence, loopback UDP.
  - Tested eight extra same-ID reconnects during active holds and eight visibility boundary crossings. Duplicate and stale sequence numbers cannot replace a newer hold or undo a release. Seats remain reserved for the life of the server.
  - [x] Keep each seat's submission number across reconnects. `reconnect_gift.rs` commits a gift, loses the reply and resends it on two later links: one item leaves the pack and newer gifts still go through.
  - [x] Save each seat's newest submission number with the zone. `elnath_server --save` keeps them in `<save>.seats`. `restart_gift.rs` loses the reply to a saved gift, restarts the zone and resends it: one item leaves the pack and the next gift goes through. `restart_gift_process.rs` does the same to a killed `elnath_server` and checks that it refuses a changed seat file. The desktop still has no caller for `resend`.
  - Stage 8B adds `elnath_server` and `elnath_client --connect` over local UDP. The desktop uses replicated poses, server-owned tasks and the existing VRM renderer. Solo remains the default.
  - [x] Predict only local movement in `--connect`, reconcile from ordered server checkpoints and interpolate other players and residents. Loopback checks cover delay, a dropped datagram and two players.
  - [x] Report rolling step and publish p50, p95 and maximum in microseconds, link bytes per second and connected seats through `ZoneServer::metrics` and the server log.
  - [x] Stress four seats across three regions on simulated in-process links (`wan_load_stress.rs`). Check bidirectional loss, jitter and reordering over 480 ticks, 24-tick blackouts during active holds, replay convergence, seat cleanup and per-seat traffic budgets.
  - [x] Hold seeded 5% and 10% random loss with jitter for 180 ticks each (3,600 in the ignored soak) while two of four seats rejoin through the bad link. Compare every client stamp and every replayed tick with the server digest. Bound acknowledgement ticks, bytes per second and step and publish p50 and p95.
  - [x] Issue BLAKE3-keyed seat tokens bound to seat, client id, issue and expiry time and protocol. `elnath_server --issue` prints them and `elnath_client --connect --token` presents them. The zone seats only verified tokens and recovers each player's saved seat after a `--save` restart, whatever the join order. Tests refuse edited, expired, future, other-key, other-client, missing, occupied and full-zone claims without changing the atlas.
  - [x] Replicate the flooded-road board and owner packs. A loopback UDP test races two claims, credits the seal maker and deliverer, drops the carrier before and after repair, then checks a late observer and a saved restart against atlas replay. The connected HUD reads the board.
  - [x] **Live & Wired** at startup. `elnath_server` accepts one previous key via `--previous-seat-key-file` and one client cutoff via `--revoke-client <id>:<unix-seconds>`. Loopback UDP tests exercise both flags.
  - [x] **Live & Wired** durable revocations. `elnath_server --revocations <path>` loads, atomically updates and polls a bounded file. `--revoke-token`, `--revoke-client` and `--revoke-only` edit it. A UDP test restarts the real binary and checks that revoked seats stay refused and a valid seat returns.
  - [x] **Live & Wired** close on revocation. The zone drops a connected player on the first update after their token is revoked, keeps the seat reserved and logs the closure. UDP tests cover token, client and seat revocations, and players who are not revoked keep playing.
  - [x] **Live & Wired** on loopback: `elnath_server --serve-login` issues connect tokens over HTTP to one trusted backend. A test goes from HTTP request to zone connection, revocation and closure.
  - [ ] **API / tests only**. Live key rotation and `ZoneServer::retire_previous_seat_keys` have UDP coverage but no control in the binary. Seat cutoffs have no CLI flag and must be written in the file.
  - [x] Issue complete Lightyear connect tokens offline with `elnath_server --issue-connect`. The issuer and zone accept private netcode and seat key files. The desktop accepts the resulting `--connect-token-file` on IPv4 loopback. UDP tests cover refusal before seating, seat verification, movement and digest convergence.
  - [x] Reuse buffers in the server tick, seat admission and revocation list, and pin protocol 9 messages and saved files byte for byte (`net_perf.rs`). An unchanged publish and an idle links update no longer allocate. The [simulation step and digest](evidence/2026-12-24-perf-net-server.md) now bound the tick.
  - Open work includes desktop expedition controls and bridge geometry, TLS and external account authentication for the login service, live internet WAN measurements and larger bot load tests, and human motion review at high refresh rates.
- [ ] **PostgreSQL 18.7 Transactional Persistence**
  - [x] Exercise `TransactionalStore` with a file per world. Commit the crate, bridge, receipt, contributor credits, Potter memories and balanced postings together. Retry after writer exit, reject conflicting operations and reverse credits once.
  - [x] Encode the file store's history in one pass with unchanged bytes. Pin the format, tamper rejection and allocation count, and add an opt-in [release profile](SYSTEMS.md#repair-history-encoding). Tests only. Each commit still rewrites the whole history.
  - [x] Keep the last verified file image in each file-store handle and splice new changes into it. Every call still reads and compares the whole file. Tests only.
  - [x] Define the [PostgreSQL 18.7 schema](../crates/elnath_net/sql/0001_transactional_persistence.sql). Statically check receipt and crate uniqueness, complete repair records, append-only history, balance reconciliation and reversal locking.
  - [x] Implement `PgStore` and the migration runner on `postgres` 0.19.15, limited to loopback without TLS. CPU tests cover the URL, redaction, error, retry and checksum rules.
  - [x] **Live & Wired** `--help`, `-h`, `--version` and `-V` exit 0 in `elnath_server` and `elnath_cli`. The `v0.1.0-playtest.1` smoke test found that `elnath_server --help` exited 1. Argument errors still exit 1 and never repeat an argument. `tests/cli_help.rs` runs both binaries.
  - [x] Add the opt-in `elnath_server --pg-schema <name>` startup check. It migrates and reads the world before the zone starts.
  - [x] Test `PgStore` retry after a lost COMMIT reply and reopen after a disconnect, using a protocol fake that evaluates no SQL.
  - [ ] Run the eight [live tests](FEATURE_CATALOG.md#transactional-repair-fixture) against PostgreSQL 18.7. None has run yet.
  - [x] Add `CommitWorker`, which runs either store on its own thread behind bounded queues, with bounded retries and shutdown.
  - [x] Submit the zone's repair to `CommitWorker` from the 60 Hz tick with `--pg-schema`. Kill the zone before and after the commit and verify that both clients recover the same repair on reconnect. Tested against the protocol fake only.
  - [ ] Repeat the zone restart test against PostgreSQL 18.7.

### M3 — Procedural World, Persistent NPCs & Economy
- [ ] **Seeded World Generation & Open-World LOD**
  - [x] Offline nav bake **Live & Wired** through `elnath_worldgen --nav SEED [X Z]`. The CPU tests check doors, workbenches, border access and matching seams across ten seeds and three regions per seed.
  - [x] Deterministic multi-biome classification (`BiomeKind`: `MeadowValley`, `HighlandPine`, `RiversideStone`, `CoastalMist` in `biome.rs`) and authored landmark slope/clearance/dry-spawn constraint validators & solvers (`constraints.rs`, `generate_constrained`). Verified across the 64-seed sweep (including flooded wilderness recovery) and 3×3 multi-region grids with zero drift on pinned v2 region/nav digests. Library and CPU tests only; see [evidence](evidence/m3-worldgen-biome-constraints.md).
  - Seeded heightfields and settlement grading feed the bake. Remaining work includes wiring `BiomeProfile` into terrain/client variation (versioned generator), typed JSON Content IR, and houses, roads and grass in neighbour regions.
  - [x] Actor clearance from 1 to 1,999 mm and millimetre routes with an expansion budget. Residents use the 450 mm bake. Other clearances are library and tests only. See the [navigation notes](SYSTEMS.md#content-and-resident-planning-gate).
  - [x] Residents follow `NavBake::find_path_mm` routes, at most 1,024 expansions each, and fall back to corner detours when there is none. The grid and routes are never saved. See the [navigation notes](SYSTEMS.md#content-and-resident-planning-gate).
  - [ ] Residents still wade when the goal is across water with no dry way round. Session journals recorded before resident routing carry no version for it and can fail `verify`. Water and slope clearance for wide actors, scatter, other characters, dormant-region walks and cross-region routes are also open.
- [ ] **Persistent NPCs & Local Model Integration**
  - Individual state, sparse relationships, event memories, utility decisions, and staged small-model dialogue/decisions (with authored fallback and offline replay).
  - [x] Client-side local LLM NPC adapter and deterministic offline replay harness (`crates/elnath_client/src/npc_llm.rs`, `tools/npc_llm_replay.py`, `tools/test_npc_llm_replay.py`). Pure-std loopback-only (`127.0.0.1` / `localhost` / `[::1]`) OpenAI-compatible HTTP client with hard timeout, response byte cap, SFW/control-char sanitizer, deterministic authored fallback, and SHA-256 context-hashed `DecisionTape` JSONL offline replay. Tests only; zero simulation digest impact. See the [evidence](evidence/m3-npc-local-llm-adapter.md).
  - [ ] Wire `npc_llm::NpcLlmClient` on a non-blocking client worker into live dialogue and VRM expression hints, and benchmark a real loopback `llama-server`.
  - Stage 5A connects `elnath_client` to the 60 Hz generated-region simulation with interpolated movement, jumping, resident routines, greeting and help, relationship HUD and clock-driven lighting. Stage 9B checkpoints the resulting state. The client supplies authored replies. Model-driven choices remain open.
  - [x] Headless input history. `SessionJournal` records accepted region or Atlas frames from tick zero. `elnath_journal record-sample FILE` writes a two-actor fixture and `verify FILE` replays with the workspace generator and checks one digest over the recorded inputs and final state. Desktop `--record-journal`, automatic server recording and replay from a checkpoint remain open.
  - Stage 6A makes buildings solid in the region simulation and adds gathering, two crafting recipes with maker history, gifting with resident gift memories and trust, and four skills, all in checkpoint schema 4.
  - Stage 6B connects F, C and G to the region journal. The desktop HUD shows progress, inventory, latest quality by craft, four skill levels, maker stamps and gift feedback. A seed 42 keyboard test covers both recipes, gift memory and replay.
  - [x] Crafting and commissions. Cottage recipe cycling, Cooking and Alchemy, three-use boosts, maker streaks, Masterwork and Legendary stamps, daily resident orders and plaza retellings run through the 60 Hz simulation. The desktop shows the nearest order and remaining boosts. Checkpoint and Atlas tests cover saved progress.
  - [x] Village stall in the headless region API. Workshop completions stock up to eight resident-stamped pots and eight blades. Select three raw payment slots and a listing, barter two raw materials for one missing material over 60 uninterrupted ticks or gift a specific inventory slot. Tests complete all four recipes in 20 regions across ten seeds and cover a wilderness crossing, simultaneous buyers, dormant stock, seated purchases, replay and pre-market saves.
  - [ ] Desktop market browsing, manual slot controls, connected listing updates and a playtest of the full shopping and delivery loop. Wilderness regions have a material exchange at spawn but no local workshops or commissions.
  - Stage 7A adds directed standing, requests for space, plaza gossip and settlement events to the region simulation. Stage 7B shows the active event under the clock and the nearest resident's standing, latest firsthand memory and latest shared news. The desktop E key switches to help after meeting, so repeated greetings require a journal test.
  - [x] Wave 6C-Sim headless bounded NPC episodic memory rings & spatial gossip (`crates/elnath_sim/src/npc_memory.rs`, tests only). Fixed 16-entry ring buffer per resident (`MAX_MEMORIES_PER_RESIDENT = 16`), integer hyperbolic decay (`MEMORY_DECAY_HALF_LIFE_TICKS = 14,400`), and 2-hop spatial gossip (`MAX_GOSSIP_HOPS = 2`, 50% sentiment attenuation, 6 m hearing radius, deduplicated by `(origin_tick, subject_actor, event_kind)`). Omitted from saves when empty so existing digests stay bit-identical. Desktop/network wiring remains open.
  - Stage 9A adds `elnath_sim::Atlas`: regions of one seed generated on demand, border crossing, empty regions that stop ticking and fast-forward at 1 Hz on return, and a save of deltas without terrain.
  - Stage 9B connects solo and server journals to Atlas. Both desktop modes swap scenery, residents and HUD coordinates on arrival. Server rooms separate regions and local cells. Optional `--save` checkpoints region deltas for solo and server. Tests cover crossing, return, replay, crafted inventory, gift memory and same-cell isolation across regions.
  - [x] M3 worldgen invariants. Across eight seeds and a 3x3 grid, all 72 bundles repeat and have reachable reed, clay and ore. [Headless tests](../README.md#headless-atlas-checks) check settlement clearance and ground-plane connectivity. Coverage is limited to these fixtures.
  - [x] [Generation and navigation profiling](SYSTEMS.md#m3-generation-and-navigation-profiling). On `secondary Windows 11 laptop` in release mode, median uncached generation fell from 17.44 to 15.40 ms, generation with cached corners from 3.90 to 2.58 ms, a bake from 0.80 to 0.58 ms and the longest route from 0.0161 to 0.0135 ms. Maze rows did not change beyond noise. `zero_drift.rs` pins every output hash from before the work.
  - [ ] Hydraulic erosion in `symbios-ground` is still most of an uncached region. Making it faster needs an upstream change with identical output, or a new generator version.
  - [x] M3 64-seed sweep. `seed_sweep.rs` checks terrain, spawn, navigation, a short simulation and its checkpoint for the home region of 64 world seeds, including 0 and `u64::MAX`. It found that a region without a settlement and with a flooded midpoint spawned new players on the lake bed. They now start on the nearest dry ground. An ignored soak runs two days per seed. Neighbour regions are outside this sweep.
  - [ ] Dry arrivals. A border crossing can still arrive under water. In a flooded wilderness region the bundle's `settlement.centre` also stays in the lake, because moving it would change the region digest and reject existing saves.
  - [x] M3 Atlas profiling. Seeds 7 and 99 exercise crafted inventory and gift memory across dormant eviction, restore and continued play. Fresh saves were 316 bytes each. After nine regions they were 44,651 and 29,234 bytes respectively. The suite reports digest, save and restore times without a wall-clock gate.
  - [x] [World digest and checkpoint profiling](SYSTEMS.md#m3-atlas-profiling). `profile_atlas` covers 1, 9, 25 and 64 visited regions, and `profile_generated_atlas` covers 1, 4 and 16 generated regions in release mode. Digests now stream into BLAKE3 and a save encodes its payload once. Median digest after a tick at 16 regions fell from 337.2 to 144.7 µs and save after a tick from 294.8 to 189.6 µs. Save bytes and digests are unchanged for seeds 0, 8, 42 and 99. A save right after a digest rose from 45.2 to 133.2 µs and restore with terrain in memory from 1990.6 to 2422.9 µs.
  - [ ] A changed world still hashes its full payload, so digest cost grows with visited regions. Hashing per region would change the digest format and needs a versioned save.
  - [x] Region prefetch cache in `Atlas` and `DistantRegionLod` in `elnath_worldgen`, both library only. A staged crossing calls the generator 0 times and keeps the digest and save bytes of on-demand generation.
  - [x] `Prefetcher` worker threads and the `RegionGenerator` erosion corner cache in `elnath_worldgen`, wired into `elnath_client` (`horizon::install`) and `elnath_server` (`serving_app`). Worker timing, order and panics leave digests, save bytes and crossings unchanged over seeds 7, 42 and 99.
  - [x] [Desktop horizon](SYSTEMS.md#implementation-boundaries). Two rings of neighbour regions with full-grid terrain and water, 16 m summaries beyond, and 8×8 hemi-octahedral tree impostors. It changes no journal, save or replay.
  - [x] Distant ground, water and tree cards follow the hour, weather and F8 style through one shared uniform. Nights dim them, rain and storms bring the haze closer. Nothing within 68 m changes.
  - [ ] Review distant land in motion for each hour, weather and style. Decide whether the painted sky needs overcast clouds.
  - [x] Solo crossings use the regions the horizon has finished. `Atlas` and `stream` generate nothing when it is warm. The journal, digest and save bytes match a run without it.
  - [x] Dry arrival at region borders. A crossing that would end under water or in a building ends on the nearest dry, open ground. Dry crossings keep their exact position. See the [border arrival notes](SYSTEMS.md#implementation-boundaries).
  - [ ] Flooded seams can move an actor up to 40 m in one step. Swimming, wading or a visible cue at the border is a design decision. A session or journal recorded over a flooded seam before this change replays to a different state.
  - [x] [Zone prefetch](SYSTEMS.md#implementation-boundaries). `elnath_server` generates the regions connected players approach on one worker thread. A warm crossing and the return after a restart generate nothing in the tick. Digests, save bytes, journals and client views match a zone without it.
  - The physics and mesh work left in a crossing frame remains open, on the server too. More than 8 missing regions near players at once still fall back to generation in the tick. Seat tokens now recover saved seats across server restarts.
  - Added deterministic checks for movement limits, corner collisions, interrupted tasks, full packs, first-contact gifts and malformed saves. Atlas replay matches across seeds 0, 42 and 9999, and across 120 border reversals with dormant eviction.
- [ ] **Economy Simulation & Invariant Stress-Testing**
  - [x] CPU-only `economy_horizons` covers two player packs, cottage crafting, boosts, daily commission races and gifts over 30/90/365 days. The stdlib `tools/economy_audit.py` checks the Rust ledger and reports cumulative ratios and net items per day.
  - [x] `tests/economy_stress.rs` runs daily trade between three regions on seeds 7, 42 and 99: gathering, crafting, boosts, orders, barter, stall purchases, gifts and border crossings. The 30/90-day test runs by default. The 365-day sweep is `#[ignore]`. [Results and limits](SYSTEMS.md#m3-trade-between-regions).
  - [x] Stall rebalance. Buying a piece costs three raw units against two for crafting it. Each kind has eight slots and a piece keeps its slot for 14 days, so unsold discards over 30 days fall from 94–98% of output to 26–29% on generated villages (seeds 7, 42 and 99). In `economy_stress`, 365-day discards fall from 87–89% of output (4,925 to 6,170 pieces) to 42% (545 to 552).
  - [x] Resident raw-material use. Practice at a full stall no longer spends a supply, so residents use one unit per piece they make. In `economy_stress` that is 1,307 to 1,310 units over 365 days instead of 6,784 to 8,077. [Results](SYSTEMS.md#m3-trade-between-regions). Discards did not improve: 27–32% of output at day 30, 38–39% at day 90 and 43% at day 365. They follow shelf life and sales, which did not change.
  - [x] Resident stores. Ariel chose Option B (`cap_64_spoilage_1250bps_tax_1`): stores hold 64, lose 12.5% each midnight, and one of the three raw units a buyer pays is a tax. A generated 16-resident village on seed 42 now holds 433 units after a year without a customer, against 21,360 before ([evidence](evidence/2026-12-25-wave-l5-net-sim-econ-option-b.md)). Still open: a stocked workshop draws residents to work 2.5 to 2.8 times as often, earning trade experience at that rate, and most resident crafts still end at the top tiers. Prior studies: [365-day cap & sink sensitivity study](evidence/m3-economy-cap-study.md) (`tools/economy_report.py`) and [Option B active daily sink sweep & Rust fixed-point spec](evidence/2026-12-25-economy-option-b-spec.md) (`tools/economy_option_b.py`).
  - [x] Fair stall slots. Open slots go first to the makers of that trade who have made fewer pieces, using the saved piece counts. All 29 makers on seeds 7, 42 and 99 now list a piece within 30 days, with and without a customer, and makers of one trade stay within two pieces of each other for a year. At most four slots wait at a time, so a maker who never works cannot empty the stall.
  - [ ] Trust saturation, for a design decision. In `economy_stress` all six maker-resident trust scores reach the cap of 100 by day 78 and have no further use for gifts or orders.
  - [x] [Forecast](SYSTEMS.md#economy-simulator) 30, 90 and 365 days for up to 256 players and residents, with optional `marimo` and `plotly` exports. It flags growing resident stores and resident craft tiers that all end at Legendary or Masterwork.
  - [x] Wave 6C-Sim headless limit-order market board (`crates/elnath_sim/src/market.rs::OrderBook`, tests only). Deterministic price-time priority (`BTreeMap`/`BTreeSet`), integer coin units, double-entry escrow & settlement invariants, exact coin & item provenance conservation across buys/sells/partial fills/cancels, configurable basis-point fee sink (`0..=5,000` bps), self-trade rejection, and an optional `resident_inventory_cap` hook for economy tuning. Omitted from saves when untouched so legacy digests stay bit-identical.
  - [ ] Wire player-to-player limit-order markets into `RegionIntent`, `elnath_net` replication (`PROTOCOL_ID` bump) and desktop HUD, and lock currency faucet/sink and `resident_inventory_cap` tuning with Ariel. Item accumulation alone does not establish price stability.

---

## Curated OSS & Technique Watchlist

### Core Stack & Engines
- `bevyengine/bevy` (`v0.20.1`, MIT/Apache-2.0) — Primary client & headless ECS engine. Check [bevy.org/assets](https://bevy.org/assets/) before hand-rolling any Bevy 0.20 subsystem (animation, shaders, terrain, foliage, audio, UI, networking).
- `not-elm/bevy_vrm1` (`v0.11.1`, MIT/Apache-2.0) — VRM 1.0, VRMA, MToon, outline pass, spring bones.
- `cBournhonesque/lightyear` (`v0.31.0`, MIT/Apache-2.0) — UDP netcode, prediction, reconciliation, AOI.
- `ponkoengine/ponko` (`v0.2.0`, MIT/Apache-2.0) — Watchlist newcomer for headless stepping & fast ECS benchmarks.
- `FyroxEngine/Fyrox` (`v1.0.0`, MIT) — Study reference for Rust animation state machines and scene editor workflows.
- `RSamaium/RPG-JS` (MIT, TypeScript 2D) — Architecture reference for "one codebase, two modes" (in-process solo/offline vs. dedicated authoritative MMO server), decoupled server/client/plugin modularity, and zone-as-room event scripting.

### QA, Tooling & Workflow
- `gamedev-skills/awesome-gamedev-agent-skills` (Apache-2.0) — `bevy-ecs` (0.20 headless `MinimalPlugins`) and `shader-programming` (outlines/Fresnel/dissolve) patterns.
- `Baylel-Games/susuki` (MIT) — Rust/`wgpu` windowless CLI screenshot/video/audio QA harness reference.
- `CoplayDev/unity-mcp` (MIT) — Study-only MCP inspection contracts (depth-limited hierarchy, filtered console, async playtest + state hash).
- `google/osv-scanner` (Apache-2.0) + `ossf/scorecard` / `CodeQL` — Automated CI dependency & SAST scanning.
- **Gray-box-first discipline** — Build and verify mechanics on gray-boxes before swapping in 3D assets; perfect one vertical-slice zone before scaling procedural generation.
- [anomalyco/baku](https://github.com/anomalyco/baku/blob/main/LICENSE) (GPL-3.0-or-later) is a development-only reference for headless Blender automation. Keep it external. No linking, vendoring or redistribution.

### 3D Assets, Characters & Rendering
- [TencentARC/Pixal3D](https://github.com/TencentARC/Pixal3D) (MIT) for image-to-mesh experiments. Check silhouette and topology against original turnarounds.
- Compare [VAST-AI-Research/SkinTokens](https://github.com/VAST-AI-Research/SkinTokens) (MIT) and [localai-org/skin-tokens.cpp](https://github.com/localai-org/skin-tokens.cpp) (Apache-2.0) on the same rigging fixture. Inspect shoulders, elbows and weight continuity.
- [donmccurdy/glTF-Transform](https://github.com/donmccurdy/glTF-Transform) (MIT) for glTF inspection. Require VRM extension, skin and expression round trips before optimization.
- [jpcy/xatlas](https://github.com/jpcy/xatlas) (MIT) for UV packing and [RodZill4/material-maker](https://github.com/RodZill4/material-maker) (MIT) for tileable materials. Compare seams and mipmaps.
- [Return7-T/nano-live2d-studio](https://github.com/Return7-T/nano-live2d-studio) (MIT) for layered portrait and face tracking references.
- [hkchengrex/MMAudio](https://github.com/hkchengrex/MMAudio) (MIT code) for offline video-to-audio timing studies. These watchlist licenses describe repository code only. Check models, third-party code, assets and outputs separately before use.
- [Anime Style](https://www.skills-hub.ai/skills/blender-skills-anime-style), [Lida eye modeling](https://github.com/Lida-V/3DCharaMakeSkills-Lida/blob/main/skills/lida-avatar-workflow/references/en/eye-modeling.md) and [Pro 3D Animator](https://github.com/matinsizen/ai-3d-animator-skill) informed the value bands, separate lids and irises, eased idle loop and multi-angle checks. No upstream assets or scripts are bundled.
- [Ajian Motion](https://github.com/Ajian-Motion/ajian-motion) (MIT engine code) supplied the stride curves in `ajian_gait.rs` and the gesture channels in `ajian_gestures.rs`. Its motor, support polygon and retargeting were not taken. Its `Ajian-AC02` character files and `Start.html` are outside the MIT grant and stay out.
- [Human Motion Foundry](https://github.com/GorgeEngine/HumanMotionFoundry) is a research reference for motion matching and foot contacts. [Kimodo for Windows](https://github.com/TheLocalLab/kimodo.cpp-windows) exports motion, with separate checkpoint and text model terms. Neither supplies the traveler mesh or runs in the client.
- `Sandflow-ai/sand3d` (Apache-2.0) — Procedural foliage/props 3D-as-code reference *(keep Dust 9B weights strictly offline R&D-only due to `CC-BY-NC-4.0`)*.
- `azakhary/humanoit` (MIT) — Reference for character sculpting, NeDO cloth/soft-tissue sim, voice-to-face, and MCP authoring.
- `EL4CTEO/blender-skills` (MIT) — Offline artist QA scripts (cel bands/inverted hulls, joint stress poses, ARKit/viseme/gaze shapekeys).
- `donk569/local-3d-character-pipeline` (MIT) — Offline Blender auto-rigging & foot-grounding QA scripts *(swap non-commercial Stage 1–2 generators before asset production)*.
- `maxliebscher/animaJS` (MIT) — Procedural wildlife gait-curve reference (263 animated animals with filmed foot-contact markers).
- `asugan/aseprite-mcp-rust` (MIT) — Pixel-art / 2D UI icon & item authoring tool.
- `fanhhh1103/nano-banana-3-live2d-rig` (MIT) — 2D portrait rigging/extraction reference.
- **Rendering techniques:** Octahedral impostors for distant forests (built for trees in `impostor.rs`); layered indie lighting/color-palette specs; real-time tiny neural post-process stylization (`wgpu` compute).

### NPCs, Voice, Economy & Compliance
- `nokeepai/Qwen4-35B-A3B-Unbound-GGUF` (Apache-2.0) — Candidate local model for creative NPC dialogue/RP prototyping.
- `unslothai/unsloth` (Apache-2.0) — Direct packed-GGUF LoRA training for typed Content IR & lore style.
- `fishaudio/realtime1-mini-thinker` — Full-duplex interruptible voice NPC candidate *(verify commercial license terms before shipping)*.
- **Real-time lip syncing:** Evaluate MIT `uLipSync` for live-mic VR players and voiced NPCs. M1 uses Rhubarb only for offline cues on a prerecorded local clip.
- `marimo-team/marimo` + `plotly/plotly.py` (Apache-2.0/MIT) — Reactive Python notebooks for MMO economy faucet/sink simulation.
- `hypercho.com` — Interactive Game Dev Dictionary for visual vocabulary & tuning baselines.
- **Pre-launch compliance checklist:** Self-hosted fonts, zero unconsented session-replay trackers, COPPA age gate, and DMCA designated agent registration before hosting UGC.
