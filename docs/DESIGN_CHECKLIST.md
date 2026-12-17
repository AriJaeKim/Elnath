# Elnath — Commercial & Indie Game Inspiration Checklist

**Research only. No files changed.** All recommendations below assume original Elnath IP, artwork, animation, shaders, sound and implementation. Commercial games provide design references and documented engineering lessons.

## 1. Architecture and priorities

Elnath should establish a single authoritative world that can be experienced through a terminal, a conventional 3D client or a headset. The distinguishing feature should be that **the world remembers what people did, and continues changing because of it.**

| Crate | Responsibility |
|---|---|
| **`elnath_core` — C** | Stable identifiers, semantic intents, content schemas, event definitions, receipts, validation and serialization. |
| **`elnath_worldgen` — W** | Deterministic terrain, settlements, buildings, resources, environmental distributions, resident origins and connectivity. |
| **`elnath_sim` — S** | Authoritative movement, physics, combat, NPC decisions, relationships, economy, persistence and multiplayer rules. |
| **`elnath_client` — V** | Rendering, animation, camera, audio, accessibility, input, XR and presentation of committed state. |

These abbreviations identify ownership throughout the checklist.

| Milestone | Priority | Exit condition |
|---|---|---|
| **M0** | Foundations and playable valley | One persistent, deterministic expedition through terminal and desktop. |
| **M1** | Anime presentation and physical presence | Convincing character, environment, traversal, interaction and isolated XR experience. |
| **M2** | Authoritative multiplayer | Two independent clients share consequences and recover correctly after failure. |
| **M3** | Living procedural world | Multiple settlements, persistent people, evolving economies and validated expansion. |

### Immediate architectural findings

The current checkout at `79984b6` already contains more functionality than parts of the feature catalog describe, including continuous regional simulation, character-controller movement, resident routines and directed player relationships.

Three foundations need particular attention.

1. **60 Hz conversion.** The backlog specifies 60 Hz, while the [current constants](C:/Users/rockw/Documents/GitHub/anime-mmo/crates/elnath_core/src/lib.rs:7), [valley content](C:/Users/rockw/Documents/GitHub/anime-mmo/content/valley.json) and parts of the specification still use 30 Hz.
2. **Unified authority.** The expedition `Game`, regional `Simulation` and desktop preview currently have separate movement paths. Integrate them behind one authoritative command and state interface.
3. **Continuous persistence.** The [current journal](C:/Users/rockw/Documents/GitHub/anime-mmo/crates/elnath_sim/src/journal.rs:9) permits 2,048 commands. Recording one command every 60 Hz tick would exhaust that limit in approximately 34 seconds. Continuous play needs compact input records, snapshots and bounded replay segments.

### 60 Hz migration checklist

Preserve real-world durations during the conversion unless playtesting explicitly changes them.

| Parameter | Current 30 Hz | Proposed 60 Hz |
|---|---:|---:|
| Simulation period | 33.33 ms | 16.67 ms |
| Travel displacement | 150 mm/tick | 75 mm/tick |
| Travel speed | 4.5 m/s | 4.5 m/s |
| Flood period | 450 ticks | 900 ticks |
| Warning begins | 270 | 540 |
| Surge begins | 360 | 720 |
| Offer lifetime | 900 | 1,800 |
| Ten-second snapshot interval | 300 | 600 |
| Gravity increment | 11 mm/tick² | 2.75 mm/tick² |
| Terminal fall displacement | 600 mm/tick | 300 mm/tick |

Use fixed-point accumulation for fractional gravity. Version the rules, content and save format together. Preserve legacy journal decoding and verify old-save migration in both front ends.

---

# 2. Anime cel-shaded graphics and art direction

## Commercial precedents

| Game | Documented lesson | Elnath application |
|---|---|---|
| **Genshin Impact** | Artist-controlled directional facial shadows, distinct character lighting, biome-specific grass and dynamically changing clouds. [GDC presentation](https://www.gdcvault.com/play/1027539) · [Technical coverage](https://ddo.4gamer.net/games/486/G048621/20210724002/) | Give artists explicit control over face shading, environmental palettes and vegetation. |
| **Wuthering Waves** | Independent character lighting, time-of-day curves, material gradients, fog and custom color grading. [Kuro Games technical interview](https://www.unrealengine.com/developer-interviews/exploring-the-post-apocalyptic-charm-of-asg-open-worlds-in-wuthering-waves) | Maintain character readability as lighting changes across a large world. |
| **Blue Protocol** | Separate shadow colors, artist-defined normals, rim masks, edge detection and special handling for facial details. [CEDEC technical coverage](https://www.famitsu.com/news/202108/25231530.html) | Build a material system designed around anime illustration. |
| **Breath of the Wild / Tears of the Kingdom** | Art direction, exploration, physical interactions and sound work together to communicate possibilities. [Nintendo GDC talk](https://gdcvault.com/play/1024562/Change-and-Constant-Breaking-Conventions) · [TotK technical talk](https://www.gdcvault.com/play/1034667/Tunes-of-the-Kingdom-Evolving) | Make landscape shapes, movement and environmental effects readable gameplay information. |
| **Granblue Fantasy: Relink** | Repeated comparison between 3D characters and original illustrations, with hand-drawn background textures. [Developer interview](https://blog.playstation.com/2024/01/30/granblue-fantasy-relink-devs-discuss-crafting-an-immersive-rpg-world-for-ps5-ps4-out-feb-1) | Establish an original illustration standard and evaluate every production model against it. |

The following implementation techniques are Elnath recommendations. The exact proprietary shader implementations of these games are generally unavailable.

## 2.1 Character rendering

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, V | ☐ Define original material categories for face, skin, hair, eyes, cloth, leather, metal, glass and emissive surfaces. |
| M0 | C, V | ☐ Record asset identity, author, source, license, revision, texture channels and content digest. |
| M1 | V | ☐ Establish an original character turnaround, proportion guide, silhouette language and expression sheet. |
| M1 | V | ☐ Implement two- or three-band diffuse shading with adjustable thresholds and derivative-smoothed transitions. |
| M1 | V | ☐ Author separate illuminated and shaded colors, with warm/cool hue shifts per material. |
| M1 | V | ☐ Maintain artist-edited shading normals separately from geometry normals where necessary. |
| M1 | V | ☐ Implement directional face-shadow maps with dedicated head-space lighting. |
| M1 | V | ☐ Preserve face readability under backlighting, overhead sunlight, indoor light and sunset. |
| M1 | V | ☐ Add masked, directional rim lighting with material-specific width and strength. |
| M1 | V | ☐ Add hair highlight bands following strand direction and authored highlight masks. |
| M1 | V | ☐ Support transparent bangs, eyelashes, eyebrows and iris highlights without unstable depth ordering. |
| M1 | V | ☐ Add eye tracking, blinking, pupil direction, expression blending and dialogue mouth shapes. |
| M1 | V | ☐ Support skin blush, dirt, wetness, injury and environmental overlays through bounded material parameters. |
| M1 | V | ☐ Differentiate cloth softness, leather sheen and metal reflections through distinct stylized responses. |
| M1 | V | ☐ Validate equipment attachment sockets, body clipping, layered clothing and dye channels. |
| M3 | C, V | ☐ Generate coherent regional clothing and character variations from approved design families. |

### Face-shadow implementation

A conventional diffuse calculation can produce distracting shadows around anime noses, cheeks and lips. Elnath should use an authored directional shadow field.

1. Paint original shadow boundaries for several light directions.
2. Convert the boundaries into a continuous signed-distance or directional threshold texture.
3. Transform the dominant light into head-local coordinates.
4. Select the appropriate side using head-relative light direction.
5. Evaluate the texture against light angle with a narrow antialiased transition.
6. Handle overhead and below-face lighting through additional channels or a dedicated vertical correction.
7. Apply environmental occlusion separately, preserving the intended facial shapes.

A mirrored single-channel map is a reasonable first experiment. Separate directional channels offer more control over asymmetrical faces and vertical lighting. [Technical face-SDF reference](https://studioraming.github.io/mingtoon-docs/en/guides/face-sdf)

**Acceptance:** Rotate the head and light independently through 360 degrees. Check each expression for flicker, abrupt shadow inversion, disappearing eyes and unwanted nose shadows.

### Outline strategy

| Technique | Strength | Limitation | Recommendation |
|---|---|---|---|
| Inverted hull | Stable character silhouettes and controllable width | Extra geometry and potential seams | M1 primary character outline, starting with existing MToon support. |
| Screen-space depth/normal edges | Internal detail, architecture and scene edges | Temporal instability, resolution dependence and stereo artifacts | M1 isolated comparison, selectively expand in M3. |
| Authored texture lines | Precise facial and costume details | Requires individual artistic work | M1 for eyes, brows, seams and decorative patterns. |
| Combined approach | Strong silhouette and selective internal detail | Double outlines and additional rendering cost | Adopt after measured comparison. |

Use the existing outline pass before introducing another. Target the project's proposed **1–3 pixel silhouette at 1080p**, then evaluate stereo visibility independently.

## 2.2 Environment rendering

| Priority | Owner | Checklist |
|---|---|---|
| M0 | W, V | ☐ Establish readable terrain silhouettes, ridge routes, water boundaries and settlement landmarks. |
| M1 | W, V | ☐ Blend biome materials through elevation, slope, moisture and generated surface weights. |
| M1 | V | ☐ Use broad terrain color gradients, low-frequency texture variation and restrained detail. |
| M1 | W, V | ☐ Generate grass clusters with species, density, height and color variation. |
| M1 | V | ☐ Blend grass roots into terrain colors and vary tip brightness. |
| M1 | V | ☐ Implement coherent wind fields across grass, trees, clothes, flags and particles. |
| M1 | V | ☐ Bend grass around nearby feet and objects using cosmetic interaction fields. |
| M1 | W, V | ☐ Construct stylized trees with distinct trunk shapes, leaf clusters, canopy normals and controlled shadow masses. |
| M1 | V | ☐ Add layered cloud silhouettes, weather transitions, cloud shadows and horizon gradients. |
| M1 | V | ☐ Implement shallow/deep water colors, animated normals, shoreline foam, caustics and stylized reflections. |
| M1 | S, V | ☐ Drive visible flood level, warning cues and crossing safety from the same authoritative state. |
| M1 | S, V | ☐ Introduce time-of-day curves for sun, moon, ambient light, fog, exposure and character fill light. |
| M1 | V | ☐ Use original color-grading profiles for dawn, midday, evening, night, interiors and storms. |
| M1 | V | ☐ Add distance fog, depth separation, contact shadows and controlled atmospheric haze. |
| M1 | V | ☐ Add dust, pollen, insects, rain splashes, fallen leaves and breath condensation where appropriate. |
| M3 | W, S, V | ☐ Implement seasonal foliage, snow coverage, wet surfaces, changing waterways and plant growth. |
| M3 | W, V | ☐ Establish regional architecture, decorative motifs, roads, farms, workshops and settlement-specific palettes. |

### Original visual direction

For the first valley, I recommend an illustrated pastoral fantasy style.

- **Characters** use precise outlines, expressive eyes, broad shadows and restrained highlights.
- **Landscape** uses softer edges, layered depth and recognizable biome silhouettes.
- **Settlements** show accumulated use through repairs, worn paths, workshops and personal belongings.
- **Magic** has distinctive shapes and controlled color accents so it remains visually exceptional.
- **Weather** changes the atmosphere while preserving navigation and hazard readability.

## 2.3 Streaming, LOD and performance

| Priority | Owner | Checklist |
|---|---|---|
| M1 | V | ☐ Frustum culling, shared meshes, GPU instancing and material consolidation. |
| M1 | V | ☐ Quality settings for shadows, foliage, outlines, particles, reflections and resolution. |
| M1 | V | ☐ Keep the local avatar and active conversation partner at full quality. |
| M1 | V | ☐ Reduce distant animation frequency, facial updates, bones and secondary physics. |
| M2 | S, V | ☐ Separate visible-character rendering budgets from server replication interest. |
| M3 | W, V | ☐ Generate terrain mesh LODs with stitched boundaries and stable transitions. |
| M3 | W, V | ☐ Bake original octahedral impostors for distant vegetation and settlements. |
| M3 | V | ☐ Crossfade LODs with hysteresis, maintain compatible shadow representations and prevent visible popping. |
| M3 | W, S, V | ☐ Stream collision and navigation before making new terrain traversable. |
| M3 | V | ☐ Bound GPU memory and prioritize nearby assets, route markers and interaction objects. |

Epic documents hemisphere impostors for distant Fortnite trees, providing a useful production example for Elnath's forests. [Impostor rendering reference](https://dev.epicgames.com/documentation/unreal-engine/impostor-baker-plugin-in-unreal-engine)

---

# 3. Game feel, traversal, combat and presence

## Commercial precedents

| Game | Element to study |
|---|---|
| [Breath of the Wild](https://www.nintendo.com/us/store/products/the-legend-of-zelda-breath-of-the-wild-us/) | Climbing, surveying destinations, gliding and player-selected routes. |
| [Tears of the Kingdom](https://www.gdcvault.com/play/1034667/Tunes-of-the-Kingdom-Evolving) | Consistent physical rules and meaningful object combinations. |
| [Genshin Impact](https://www.playstation.com/en-us/games/genshin-impact/) | Fluid transitions between traversal modes and visually readable terrain. |
| [Celeste](https://maddymakesgames.com/articles/celeste_and_forgiveness/index.html) | Coyote time, jump buffering and intentional forgiveness. |
| [VRChat](https://creators.vrchat.com/worlds/components/vrc_pickup/) | Grip poses, pickup proximity, hold modes and desktop interaction accommodations. |
| [Resonite](https://wiki.resonite.com/Context_menu) | Physical grabbing, distance manipulation and flexible interaction preferences. |
| [Half-Life: Alyx](https://www.half-life.com/en/alyx/) | Teleport, shift and continuous locomotion options. |
| [Zenith: The Last City](https://blog.playstation.com/2022/01/26/how-ramen-vr-built-zenith-the-last-city-an-epic-vrmmo-out-tomorrow/) | VR climbing, gliding, gesture combat and physical crafting. |

## 3.1 Movement and traversal

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, S | ☐ One fixed 60 Hz movement authority, deterministic input ordering and replayable movement state. |
| M0 | C, V | ☐ Semantic movement, jump, interact, cancel, confirm and release intents across devices. |
| M0 | S | ☐ Normalize diagonal movement and validate displacement, acceleration and grounded state. |
| M0 | S | ☐ Preserve movement and travel outcomes across save, restore and replay. |
| M1 | S | ☐ Implement separate acceleration, braking, reverse-direction and airborne steering curves. |
| M1 | S | ☐ Add jump buffering, coyote time, variable jump height and controlled landing recovery. |
| M1 | S | ☐ Handle stairs, slopes, sliding, narrow ledges, ceilings, moving supports and falling. |
| M1 | W, S | ☐ Identify climbable surfaces, ledge clearance, handhold availability and mantle destinations. |
| M1 | S, V | ☐ Implement climb, lateral movement, mantle, drop, stamina consumption and safe detachment. |
| M1 | S, V | ☐ Implement glide deployment, descent speed, turning, updrafts, cancellation and landing. |
| M1 | S, V | ☐ Implement wading, swimming, surface transitions, current response and shoreline recovery. |
| M1 | S | ☐ Define carrying restrictions, heavy-object movement, stamina costs and interaction interruptions. |
| M1 | S, V | ☐ Provide fall recovery, stuck detection and accessible route alternatives. |
| M2 | S, V | ☐ Predict local movement, reconcile authoritative corrections and interpolate remote actors. |
| M3 | W, S | ☐ Validate generated traversal networks against every supported movement mode. |

### Suggested initial tuning experiments

These are original starting values for playtesting.

| Parameter | Initial experiment |
|---|---:|
| Walk speed | 1.6–2.0 m/s |
| Run speed | 4.5 m/s |
| Sprint speed | 6–7 m/s |
| Time to running speed | 120–220 ms |
| Ground braking | 80–150 ms |
| Coyote time | 5–8 ticks |
| Jump buffer | 6–9 ticks |
| Jump apex | 0.35–0.5 seconds |
| Ground interaction reach | 2 m |
| Mantle assistance | 0.3–1.2 m, subject to clearance |

Evaluate responsiveness with and without animation, at multiple frame rates and under network latency.

## 3.2 Camera, animation and physical presence

| Priority | Owner | Checklist |
|---|---|---|
| M1 | V | ☐ First-person and third-person views with adjustable FOV, sensitivity and camera distance. |
| M1 | V | ☐ Sphere-cast camera collision, obstruction handling and gradual restoration of camera distance. |
| M1 | V | ☐ Shoulder switching, focus targets, optional recentering and conversation framing. |
| M1 | V | ☐ Separate camera position from authoritative character collision. |
| M1 | V | ☐ Idle, walk, run, sprint, stop, pivot, jump, landing and carrying animation blends. |
| M1 | V | ☐ Directional locomotion, slope lean, turn-in-place and stride correction. |
| M1 | V | ☐ Foot-grounding IK with support detection, planted-foot locking and pelvis correction. |
| M1 | V | ☐ Two-bone hand IK, elbow hints and task-specific grip sockets. |
| M1 | V | ☐ Gaze targets, breathing, expression changes, fidgets and posture variation. |
| M1 | V | ☐ Hair springs, accessory motion, cloth collision and teleport reset. |
| M1 | V | ☐ Material-specific footsteps, landing sounds, cloth movement, spatial ambience and haptics. |
| M1 | V | ☐ Captions, remapping, scalable text, motion reduction and left-handed controls. |
| M3 | V | ☐ Contextual gestures and social body language during NPC conversations and shared work. |

For procedural animation, evaluate the layering principles in [GDC's IK Rig presentation](https://gdcvault.com/play/1022984/IK-Rig-Procedural-Pose).

Target less than 5 cm of planted-foot drift and hand-placement error on the reference rig, consistent with the existing mechanics proposal.

## 3.3 Combat and action feel

Combat style remains an open product decision. The first repair remains fully playable without combat.

| Priority | Owner | Checklist |
|---|---|---|
| M1 | C, S | ☐ Define action phases, allowed transitions, cancellation windows and resource costs. |
| M1 | S | ☐ Implement anticipation, active contact, follow-through, recovery and interruption. |
| M1 | S | ☐ Validate hit volumes, hurt volumes, facing, obstruction, range and one hit per activation. |
| M1 | S | ☐ Implement dodge, guard, stamina recovery, invulnerability windows and stagger. |
| M1 | V | ☐ Provide readable attack silhouettes, directional telegraphs and recovery poses. |
| M1 | V | ☐ Add short local hitstop, hit sparks, impact sounds, controller feedback and restrained camera effects. |
| M1 | V | ☐ Disable forced headset motion and provide reduced-impact options. |
| M1 | S, V | ☐ Test manual action targeting and assisted hybrid targeting against the same encounter. |
| M1 | S | ☐ Implement reversible training encounters with safe exit and no permanent penalties. |
| M2 | S | ☐ Resolve simultaneous contacts consistently and reject duplicate or stale attack commands. |
| M3 | W, S | ☐ Validate enemy groups, encounter density, escape routes, difficulty bounds and reward budgets. |

Hitstop should pause selected local animation and effects while the authoritative MMO clock continues. [Masahiro Sakurai's explanation of hitstop](https://www.youtube.com/watch?v=OdVkEOzdCPw)

## 3.4 Flat-screen and VR parity

The headset must remain responsive independently of simulation cadence.

| Layer | Target cadence |
|---|---:|
| Authoritative simulation | 60 Hz |
| Desktop presentation | 60–144+ Hz |
| XR presentation | 90–120 Hz |
| 90 Hz stereo frame budget | 11.11 ms |
| 120 Hz stereo frame budget | 8.33 ms |
| Expensive NPC deliberation | Event-driven or staggered |
| Distant cosmetic animation | Reduced according to visibility |

Use the XR runtime's predicted display timing for presentation. [OpenXR frame timing specification](https://registry.khronos.org/OpenXR/specs/1.0-khr/pdf/xrspec.pdf#page=183)

| Interaction | Desktop | VR | Shared authoritative result |
|---|---|---|---|
| Pick up | Aim and press | Reach and grip | Validated object reservation |
| Carry | Equipped carry pose | Tracked grip pose | Single object owner |
| Offer item | Select recipient | Extend object toward recipient | Pending offer |
| Accept | Confirm | Grip and confirm | Atomic transfer |
| Craft | Select recipe and interact | Manipulate ingredients and tools | Validated recipe completion |
| Climb | Direction and climb input | Grip and pull | Valid surface traversal |
| Glide | Deploy and steer | Gesture or accessible button | Same flight constraints |
| Attack | Button and aim | Gesture or button | Same action timing and damage rules |
| Inspect | Focus and select | Reach, point or gaze | Same inspectable information |

### XR checklist

- **M0 — C:** Device-independent interaction contracts and stable target IDs.
- **M1 — V:** Isolated stereo experiment behind serialized intents and pose inputs, respecting the current Bevy/OpenXR compatibility gap.
- **M1 — V:** Seated and standing calibration, height adjustment, snap turning, smooth turning, teleportation and immediate exit.
- **M1 — V:** Grip offsets, two-handed grips, hand collision feedback, object highlighting and reach assistance.
- **M1 — S:** Validate reach from authoritative body position, path legality and ownership.
- **M2 — S, V:** Replicate bounded avatar poses, interpolate remote movement and handle tracking loss.
- **M2 — S, V:** Personal-space controls, mute, block, consent and restricted pose visibility.
- **M3 — V:** Sustained full-session hardware testing across supported headset configurations.

Keep raw room geometry, eye tracking and device-specific biometric information outside replicated gameplay state.

---

# 4. Living world and emergent AI people

## Commercial precedents

| Game | Element to adapt |
|---|---|
| [Dwarf Fortress](https://www.bay12games.com/dwarves/dev_2013.html) | Historical events, information propagation, refugees and reactions to imperfect knowledge. |
| [RimWorld](https://rimworldgame.com/) | Needs, moods, social relationships, individual capabilities and event pacing. |
| [Kenshi](https://store.steampowered.com/app/233860/Kenshi/) | Autonomous factions, economic roles, settlement consequences and ordinary player status. |
| [Mabinogi](https://store.steampowered.com/app/212200) | Multiple life paths, commerce and creative activities. Its [part-time job system](https://zermoth.net/mabinogi/library/Show.aspx?id=402-008&lang=en) provides a useful model for scheduled employment. |
| [Rune Factory 5](https://www.xseedgames.com/games/rune-factory-5/) | Community activities, festivals, relationships and shared leisure. |
| [Stardew Valley](https://stardewvalleywiki.com/Abigail) | Individual schedules that account for seasons, weather, relationships and exceptions. |
| [Skyrim Radiant AI](https://starfield.creationkit.bethesda.net/Package_Stack) | Prioritized behavior packages selected through schedules and conditions. |

## 4.1 Individual person model

Every resident should be individually addressable and have a reason to act.

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, W | ☐ Stable identity, name, background, personality, motivation, occupation and home. |
| M0 | S | ☐ Persistent individual goals, needs, relationship records and witnessed events. |
| M0 | S | ☐ Record promises, contributor recognition and outstanding obligations. |
| M1 | V | ☐ Communicate current activities through animation, expression, dialogue and surroundings. |
| M3 | C, W | ☐ Generate family ties, education, profession, cultural background and prior history. |
| M3 | S | ☐ Maintain food, rest, shelter, safety, sociability, purpose, livelihood and recreation needs. |
| M3 | S | ☐ Maintain skills, work preferences, fears, aspirations, values and personal boundaries. |
| M3 | S | ☐ Determine mood from recent experiences, physical condition and unresolved needs. |
| M3 | S | ☐ Track household responsibilities, inventory, workplace, income and commitments. |
| M3 | S | ☐ Represent injuries, recovery, changing occupations and relocation. |
| M3 | S | ☐ Preserve individual continuity through region unloading, migration and world revisions. |

The existing [resident routine implementation](C:/Users/rockw/Documents/GitHub/anime-mmo/crates/elnath_sim/src/routine.rs) already provides a useful foundation through five needs, personality, motivation, daily phases and remembered favors.

## 4.2 Decision architecture

Use an explicitly layered decision process.

| Layer | Function | Owner |
|---|---|---|
| Perception | Determine visible, audible and otherwise learned information. | S |
| Memory | Retrieve relevant witnessed events, reports and commitments. | S |
| Eligibility | Remove physically impossible, forbidden or unaffordable actions. | S |
| Priorities | Handle emergencies, urgent duties and promises. | S |
| Utility | Score remaining actions against needs, traits, preferences and effort. | S |
| Planning | Choose destinations, tools, reservations and action sequences. | S |
| Language | Render an appropriate response from validated facts and choices. | S, V |
| Execution | Perform the chosen action through ordinary simulation rules. | S |
| Reflection | Record consequences, emotional changes and revised relationships. | S |

A proposed utility function can combine need urgency, personal values, relationship obligations and expected benefit, then subtract travel cost, risk and interruption cost.

Include commitment hysteresis so an NPC can finish a meal, conversation or work task without endlessly switching priorities.

### Simulation frequency

| Activity | Proposed cadence |
|---|---|
| Nearby movement and collision | 60 Hz |
| Active combat decisions | 5–10 Hz or relevant events |
| Routine reconsideration | Approximately once per simulated second |
| Schedule transitions | At scheduled boundaries |
| Distant economic activity | Coarse deterministic world steps |
| Dormant residents | Next relevant scheduled event |
| Language generation | Asynchronous, outside the tick |

Expensive intelligence should run when it can change an outcome. Preserve deterministic ordering for every admitted result.

## 4.3 Schedules, weather and occupations

| Priority | Owner | Checklist |
|---|---|---|
| M0 | S | ☐ Preserve the potter and apprentice's essential duties during the valley experiment. |
| M3 | W, S | ☐ Assign homes, workplaces, shops, gathering sites, social destinations and emergency shelters. |
| M3 | S | ☐ Generate daily, weekly and seasonal routines with travel time. |
| M3 | S | ☐ Schedule meals, work, errands, visiting, hobbies, leisure and sleep. |
| M3 | S | ☐ Support seasonal occupations, planting, harvest, fishing and winter preparation. |
| M3 | S | ☐ Allow rain, storms, heat, cold and flooding to change behavior. |
| M3 | S | ☐ Provide schedule exceptions for illness, festivals, family needs and emergencies. |
| M3 | W, S | ☐ Validate destination reachability and provide alternate routes or substitute activities. |
| M3 | S | ☐ Reserve workstations, beds, seating, resources and transport capacity. |
| M3 | S | ☐ Let NPCs recruit helpers, negotiate work and seek replacement services when necessary. |
| M3 | V | ☐ Let players infer routines through shop signs, visible behavior and conversations. |

## 4.4 Memory, gossip and information propagation

**An event occurring and an NPC knowing about it are separate facts.**

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, S | ☐ Event IDs, participants, location, tick, consequences and visibility. |
| M0 | S | ☐ Distinguish direct witnesses, participants, recipients and uninformed residents. |
| M0 | S | ☐ Record the source and time of reported information. |
| M0 | S | ☐ Preserve contribution memories across delivery retries and restart. |
| M3 | S | ☐ Add confidence, emotional significance, relevance and source credibility. |
| M3 | S | ☐ Allow conversations to propagate selected information between residents. |
| M3 | S | ☐ Propagate remote news through travelers, merchants, messengers and public notices. |
| M3 | S | ☐ Deduplicate repeated stories by originating event and information lineage. |
| M3 | S | ☐ Resolve conflicting reports through evidence and reliable sources. |
| M3 | S | ☐ Forget or summarize ordinary episodes while retaining major life events and obligations. |
| M3 | S | ☐ Prevent private information from leaking through dialogue or public reputation. |
| M3 | V | ☐ Distinguish witnessed facts, rumors and uncertainty in natural conversation. |

### Example

A player repairs the bridge.

- The potter witnesses the delivery and remembers the contributors.
- The apprentice learns about it when the potter tells them.
- A merchant crosses the reopened bridge the next morning.
- The merchant reports improved travel conditions in the neighboring town.
- A trader changes their delivery route.
- The local market receives more goods.
- The workshop begins considering its next project.

Every step has a cause, a time and an attributable state change.

## 4.5 Relationships, reputation and romance

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, S | ☐ Directed relationships keyed by individual identities. |
| M3 | S | ☐ Track familiarity, trust, affection, respect, gratitude, resentment and reliability separately. |
| M3 | S | ☐ Distinguish personal reputation from household, guild and faction reputation. |
| M3 | S | ☐ Let shared experiences influence relationships according to individual values. |
| M3 | S | ☐ Add diminishing returns for repetitive gifts and identical favors. |
| M3 | S | ☐ Support disagreements, reconciliation, changing opinions and broken promises. |
| M3 | S | ☐ Let NPCs independently develop friendships and relationships with other NPCs. |
| M3 | S | ☐ Restrict romantic eligibility to adult characters and require mutual interest and consent. |
| M3 | S | ☐ Support rejection, relationship boundaries, withdrawal and non-romantic friendships. |
| M3 | S | ☐ Preserve NPC autonomy and prevent relationship progression through unwanted repeated contact. |
| M3 | V | ☐ Communicate boundaries clearly and allow players to disable romance participation. |

Romance, marriage, aging and generational simulation remain product proposals requiring their own decisions.

## 4.6 Emergent world events

| Event | Trigger | Consequence |
|---|---|---|
| Food shortage | Persistent unmet consumption | Higher demand, relief work, changed meals and trade routes |
| Festival | Calendar, available supplies and community support | Temporary stalls, activities, visitors and social encounters |
| Migration | Sustained hardship, opportunity or danger | Relocation, household changes and new labor demand |
| Bridge damage | Validated environmental event | Detours, delivery delays and public repair commission |
| Workshop expansion | Sustained surplus and demand | New workstations, apprentices and production capacity |
| Merchant arrival | Reachable profitable route | New goods, news and temporary employment |
| Labor shortage | Missing skilled residents | Recruitment, apprenticeship and contract opportunities |
| Faction disagreement | Competing resource claims | Negotiation, alternative suppliers or project delays |
| Community recovery | Sufficient completed contributions | Permanent visible improvement and new opportunities |

**M3 — W, S, V:** Each event needs prerequisites, resource funding, cooldowns, affected residents, visible consequences, recovery conditions and a recorded outcome.

### AI-generated dialogue and decisions

- **M0:** Run the existing potter and apprentice inference experiment against validated legal choices.
- **M0:** Record accepted choices, evidence references, model version, fallback reason and applied tick.
- **M3:** Expand to individual memories, preferences, conversations and bounded planning.
- **M3:** Revalidate stale responses before applying them.
- **M3:** Ensure model unavailability cannot halt the simulation.
- **M3:** Replay accepted external decisions without rerunning inference.

Models can propose meaningful behavior and language. The simulation remains responsible for factual knowledge, inventory, relationships, permissions and consequences.

---

# 5. MMO economy, crafting, housing and social systems

## Commercial precedents

| Game | Element to adapt |
|---|---|
| [Mabinogi](https://store.steampowered.com/app/212200) | Crafting and commerce as identities alongside combat, plus music, employment and personal expression. |
| [Final Fantasy XIV](https://na.finalfantasyxiv.com/lodestone/topics/detail/464263b3ce6026cdf98a49bf8f98c204c6199e5a) | Cooperative workshops and company projects. Its [6.3 patch notes](https://na.finalfantasyxiv.com/lodestone/topics/detail/2ebebcdeedfecd2af0bf4cd5ce2d707e35f50d70) also document transferring signatures from containers to their contents. |
| [Albion Online](https://albiononline.com/news/guide-refining) | Regional production incentives, resource processing and player-driven supply chains. Its [Black Market design](https://albiononline.com/news/video-black-market-feature) connects crafted goods with PvE demand. |
| [Black Desert Online](https://www.sa.playblackdesert.com/es-mX/Wiki?wikiNo=29) | Buildings with different functions, worker lodging, workshops, production sites and town storage. |
| [EVE Online](https://www.eveonline.com/news/view/monthly-economic-report-may-2026) | Regular measurement of production, destruction, currency creation and price indices. |

## 5.1 Item identity and maker provenance

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, S | ☐ Stable item-instance, maker, owner, operation and contract identifiers. |
| M0 | S | ☐ Preserve the original seal maker through transfer, consumption and repair credit. |
| M0 | S | ☐ Separate creation, possession, delivery and consumption. |
| M0 | V | ☐ Show creator, current owner, intended use and contribution history. |
| M2 | S | ☐ Persist immutable creation records and transactional ownership changes. |
| M3 | C, S | ☐ Add material origins, recipe revision, workshop, quality and creation location. |
| M3 | S | ☐ Retain significant repair, modification, enchantment and restoration history. |
| M3 | S | ☐ Preserve lineage across item transformation, splitting and merging. |
| M3 | V | ☐ Provide inspectable maker marks, commissions and notable item histories. |
| M3 | S | ☐ Respect display-name changes and player privacy while retaining stable internal attribution. |

Use individual identities for distinctive equipment and notable crafted goods. Use quantity-bearing batches with provenance records for bulk materials.

## 5.2 Gathering and supply chains

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C, S | ☐ Validate the clay-and-fiber recipe, ingredient consumption and seal production. |
| M3 | W | ☐ Generate renewable resources from biome, geology, elevation, moisture and season. |
| M3 | S | ☐ Track resource depletion, regeneration, harvest eligibility and reserved quantities. |
| M3 | S | ☐ Support farming, fishing, forestry, mining, gathering and animal products. |
| M3 | C, S | ☐ Define raw, refined, intermediate and finished goods with quantities and yields. |
| M3 | S | ☐ Represent skill, tool condition, workstation requirements, quality and processing time. |
| M3 | S | ☐ Support production queues, interruptions, cancellation and capacity limits. |
| M3 | S | ☐ Validate storage access, stack limits, transport, cargo restrictions and delivery. |
| M3 | S | ☐ Allow NPC producers and consumers to participate through ordinary economic rules. |
| M3 | V | ☐ Display ingredient availability, expected output, remaining time and meaningful alternatives. |
| M3 | S | ☐ Analyze recipe cycles for unintended infinite production or currency creation. |

### Example supply chain

**Riverbank clay → prepared clay → fired ceramic tile → roof repair → occupied workshop → increased local production.**

Each transformation should leave an attributable material record and an observable world consequence.

## 5.3 Trade and monetary stability

| Priority | Owner | Checklist |
|---|---|---|
| M0 | S | ☐ Keep the first valley repair currency-free. |
| M0 | S | ☐ Require explicit offers, acceptance, cancellation and expiry. |
| M2 | C, S | ☐ Use integer currency units, durable transaction IDs and checked arithmetic. |
| M2 | S | ☐ Enforce balanced ledger postings, atomic transfers and durable receipts. |
| M3 | S | ☐ Add funded NPC purchase orders, contracts, buy orders and sell orders. |
| M3 | S | ☐ Reserve goods and money through escrow before commitments are accepted. |
| M3 | S | ☐ Support partial fulfillment, settlement, cancellation and expiry. |
| M3 | S | ☐ Introduce regional prices based on available supply, demand and transport cost. |
| M3 | S | ☐ Track currency creation, currency removal and transfers independently. |
| M3 | S | ☐ Track resource production, consumption, destruction, recycling and held inventory. |
| M3 | S | ☐ Detect abnormal trading patterns, circular trades and repeated entitlement claims. |
| M3 | V | ☐ Display unit price, total price, fees, delivery location, order history and settlement status. |

### Economic accounting

Every currency change should satisfy:

`Closing supply = opening supply + issued currency − retired currency`

Transfers between players, NPC wallets and funded treasuries preserve aggregate currency supply.

| Currency sources | Currency sinks |
|---|---|
| Explicitly budgeted world issuance | Retired transaction fees |
| Funded expansion allocations | Maintenance charges that remove currency |
| Controlled reward pools funded through issuance | Retired housing or service charges |

A treasury-funded commission is a transfer once the treasury has been funded. Avoid counting the payment twice.

Track physical goods separately. Item decay and consumption can remove goods without removing currency.

### M3 first economic experiment

The existing mechanics proposal offers a sensible bounded starting point.

- One town treasury containing 100 integer tokens.
- One order requesting two units.
- Five tokens per unit.
- Ten tokens reserved before publication.
- Exactly one payout per accepted unit.
- Cancellation returns remaining escrow.
- No unlimited vendor buyback.

Run 30-, 90- and 365-day simulations under population growth, resource shortages, inactivity, concentrated wealth and disrupted transport.

Measure money supply, price baskets, transaction volume, median wealth, wealth concentration, stockouts, crafting profitability and time required to obtain essential goods.

## 5.4 Housing and workshops

| Priority | Owner | Checklist |
|---|---|---|
| M3 | W, C | ☐ Generate residential lots, workshops, farms, roads, entrances and utility access. |
| M3 | S | ☐ Define ownership, tenancy, household membership and access permissions. |
| M3 | S | ☐ Validate placement boundaries, collision, structural support and reachable exits. |
| M3 | V | ☐ Provide placement previews, rotation, snapping, free placement and undo before commitment. |
| M3 | S | ☐ Support furniture, storage, gardens, crafting stations and functional room assignments. |
| M3 | S | ☐ Assign worker capacity, production queues, operating supplies and storage connections. |
| M3 | S | ☐ Separate visitor, resident, decorator, storage and administrative permissions. |
| M3 | S | ☐ Preserve belongings when a property changes use or ownership. |
| M3 | W, S | ☐ Protect occupied homes and active workshops during procedural expansion. |
| M3 | S, V | ☐ Support shared meals, hosted gatherings, public workshops and visible neighborhood improvements. |

Housing should make it possible to live somewhere, maintain a profession and develop relationships with nearby residents.

## 5.5 Parties, guilds and community

The [FFXIV party manual](https://na.finalfantasyxiv.com/game_manual/pp/) provides a useful reference for explicit group formation and cooperative play.

| Priority | Owner | Checklist |
|---|---|---|
| M2 | C, S | ☐ Invitations, acceptance, decline, departure, disconnect and leadership transfer. |
| M2 | S | ☐ Shared objective visibility without automatic inventory or ownership privileges. |
| M2 | S | ☐ Preserve earned maker and delivery credit when a party dissolves. |
| M2 | V | ☐ Party status, location indicators, communication preferences and accessibility. |
| M2 | S, V | ☐ Mute, block, report, invitation restrictions and trade consent. |
| M3 | C, S | ☐ Guild creation, membership, ranks, permission scopes and audit history. |
| M3 | S | ☐ Cooperative projects, attributable deposits and contribution records. |
| M3 | S | ☐ Guild workshops and permission-controlled shared facilities. |
| M3 | S | ☐ Preserve contributions and personal property after departure. |
| M3 | S, V | ☐ Community boards, employment listings, festivals, performances and player-organized events. |

The first guild experiment should retain the proposed contribution-only structure, with no unrestricted shared withdrawals.

---

# 6. Anti-exploit and persistence invariants

These requirements apply across traversal, relationships, crafting, trading and world generation.

| Priority | Invariant | Required test |
|---|---|---|
| M0 | One operation produces one result. | Repeat the same operation and compare receipts. |
| M0 | An operation ID cannot represent two different requests. | Submit a changed payload with the original ID. |
| M0 | One crate has one owner. | Race two pickup attempts. |
| M0 | One delivery produces one repair. | Retry through a second operation ID. |
| M0 | Failed crossings preserve unconsumed property. | Fail the ford, return by ridge and verify inventory. |
| M0 | Maker credit follows the actual consumed seal. | Exchange seals, abandon a trip and start another. |
| M0 | Replay reproduces authoritative state. | Run identical inputs, snapshot, restore and compare digests. |
| M2 | Committed changes survive lost acknowledgments. | Stop the server after database commit and retry. |
| M2 | A disconnected session cannot continue writing. | Reconnect and submit commands from the old session. |
| M2 | Partial state cannot escape a transaction. | Interrupt delivery at each persistence boundary. |
| M2 | Replication cannot duplicate effects. | Reorder, duplicate and delay messages. |
| M3 | Currency and goods remain balanced. | Verify ledger totals and inventory conservation after every operation. |
| M3 | A reservation can settle or release once. | Race order acceptance with cancellation. |
| M3 | Repeatable recipes cannot produce undeclared scarce assets. | Enumerate bounded production chains and cycles. |
| M3 | NPCs act only on available knowledge. | Test absent witnesses, contradictory rumors and private facts. |
| M3 | One zone owns a migrating entity. | Interrupt migration before and after ownership transfer. |
| M3 | World evolution preserves commitments. | Promote a new region revision with active contracts and occupied homes. |

---

# 7. Continuously growing procedural world

The four research domains depend on a shared expansion mechanism.

| Priority | Owner | Checklist |
|---|---|---|
| M0 | C | ☐ Versioned content schemas, stable IDs, generator revisions and deterministic seeds. |
| M0 | W | ☐ Repeatable terrain and settlement generation with matching region borders. |
| M1 | W, V | ☐ Establish the visual grammar for one complete biome and settlement. |
| M2 | S | ☐ Persist dynamic changes independently of immutable generated terrain. |
| M3 | W | ☐ Generate watersheds, climate, biomes, resources, wildlife habitats and road networks. |
| M3 | W | ☐ Generate settlement shapes from geography, population, available materials and economic purpose. |
| M3 | W | ☐ Generate buildings with accessible entrances, useful interiors and navigation anchors. |
| M3 | W, S | ☐ Generate residents with plausible households, jobs, relationships and resource requirements. |
| M3 | W, S | ☐ Validate population support, essential services, economic cycles and migration paths. |
| M3 | W, S | ☐ Expand through proposed, validated and versioned world additions. |
| M3 | S | ☐ Maintain a durable history of modifications, construction, damage and ownership. |
| M3 | S | ☐ Simulate distant regions through scheduled economic and social changes. |
| M3 | S, V | ☐ Maintain discoverable history through architecture, records, stories and physical evidence. |
| M3 | W, S | ☐ Test seeds 0–999, generation order independence, inaccessible settlements and rollback. |

### World evolution rule

Generate the initial world once, preserve its identity, and evolve it through recorded changes.

A village that develops into a trade town should retain its original families, important buildings, player contributions and history wherever possible. Expansion should accumulate history rather than repeatedly replace it.

---

# 8. Verification and acceptance

| Milestone | Required evidence |
|---|---|
| **M0** | 60 Hz migration verified, one authoritative expedition, terminal-to-desktop and desktop-to-terminal saves, deterministic replay, single delivery receipt, persistent contributor memories. |
| **M1** | Original character and environment visual review, fixed-camera captures, movement tests, both combat adapters, IK measurements, one shared desktop/XR interaction and actual headset measurements where available. |
| **M2** | Two independent clients, restart and reconnect convergence, transactional delivery, duplicate resistance, network impairment testing and measured server tick costs. |
| **M3** | Multiple validated settlements, historical continuity, resident knowledge propagation, economic stress tests, seasonal changes, procedural expansion and recovery from interrupted migration. |

### Performance targets

- Authoritative simulation p99 tick work below **16.67 ms**, with no accumulating simulation debt.
- Desktop presentation at **60 FPS or higher** on declared reference hardware.
- VR presentation at the selected native **90–120 Hz** runtime cadence.
- Representative scenes with one and 40 visible avatars.
- Separate multiplayer density experiments with 100, 500 and 1,000 connected bots.
- Measure CPU and GPU time, memory, VRAM, network bandwidth, missed frames, corrections and persistence latency.
- Record hidden GPU smoke, interactive desktop playtests and actual headset testing separately.

These are proposed acceptance targets. No performance measurements or playtests were conducted during this research.

---

# 9. Recommended implementation order

1. **Unify the simulation and convert it to 60 Hz.** Preserve existing expedition outcomes and saves.
2. **Make the valley genuinely playable in 3D.** Complete the entire existing expedition through semantic desktop controls.
3. **Finish one original anime character.** Validate face lighting, hair, outlines, expressions and movement under changing conditions.
4. **Finish one visually coherent valley.** Establish terrain, foliage, water, weather, lighting and audio.
5. **Make physical interaction convincing.** Establish ground contact, carrying, crafting, offering and receiving.
6. **Make the two existing residents genuinely persistent people.** Demonstrate personal knowledge, obligations, routines and independent decisions.
7. **Prove desktop and XR parity.** Complete the same handoff using both interaction systems.
8. **Prove shared multiplayer consequences.** Two players complete the repair, restart and retain their contributions.
9. **Introduce one complete supply chain.** Show gathering, production, transport, consumption and a visible settlement improvement.
10. **Expand into a neighboring settlement.** Let information, goods and people travel between them.

The strongest demonstration of Elnath's intended experience would be a player returning after a long absence to discover a familiar settlement that has grown, residents who remember them, an object they made still being used, and new opportunities caused by earlier decisions. Every system above should contribute toward making that experience possible.