# Mechanics lock proposal · The flooded road

2026-12-17 JST · Pre-M0 design review · [Spec](./SPEC.md) · [Paper fixture](./CORE_LOOP.md) · [Source and license checks](./OSS_LANDSCAPE.md#production-research-additions)

**What the first build must prove.** Two people can divide the work, one person can finish alone, and a stranger can understand what changed after a restart. The decisive test is a dropped delivery reply followed by another attempt. There must still be one repair, one receipt and one memory per contributor.

The spec controls architecture and policy. The paper fixture controls player outcomes. The rules and numbers below fill gaps as **proposed test defaults**. They have no playtest or runtime evidence yet. Where a product decision remains open, use the indicated fixture without treating it as approval for release.

## Locked decisions

Approved by Ariel at 2026-12-23 06:23 JST ("looks good to me i approve"). IDs and titles follow §3 of the 2026-12-23 morning review. A locked decision records design and policy. It does not mean the change is implemented. Where a row differs from the proposed defaults below, the row wins.

| ID | Decision | Locked choice |
|---|---|---|
| #3 | Action combat or training posts? | One optional training-post encounter that tests both combat styles. The bridge repair stays noncombat. |
| #4 | Dodge tuning? | The lock's 1.5 m over 10 ticks is the baseline (§4). |
| #5 | Stamina scale: 600/120 or 100/30? | 600 max with a 180 dodge cost, keeping the 30% cost with finer steps. |
| #6 | Who owns `V`? | Village requests keep `V`. Style switching moves to a free key. |
| #7 | Day length: 4 minutes or longer? | Keep 240 s for now and tie daily reward caps to a longer period. |
| #8 | Trust decay? | −1 per day with a floor of 2. |
| #9 | Barter at 2-for-1? | Yes, taking 60 ticks. |
| #10 | MPL-2.0 wording at `SPEC.md:18`? | Allow MPL-2.0 packages that appear only in `Cargo.lock` and link into no build. This covers `dyn-eq 0.1.4` only. |
| #11 | Bevy default font (OFL-1.1)? | A named exception for that one font, with its license in `NOTICE`. |
| #12 | `ffmpeg` for `--qa-video`? | Use the installed 7.1.1 by its explicit path, `C:/ffmpeg/bin/ffmpeg.exe`. Keep it out of the repo. |

Parameters these approvals leave open: the free key for #6, the longer reward period for #7, and whether #4's 10 ticks mean this document's 30 Hz step (0.33 s) or the current 60 Hz simulation (0.17 s).

## Open decisions

| Decision | Options and consequence | Safe experiment while open |
|---|---|---|
| Combat style | Action rewards aim and dodge timing. Hybrid selects a visible opponent and uses a skill bar, reducing camera demands. | Keep the repair noncombat. Compare both adapters against the same optional encounter in M1 (locked decision #3). |
| Abandoned communal crate | Indefinite ownership with explicit release preserves the strongest reading of the fixture but can stall the settlement. A posted rescue deadline allows reassignment after fair warning. | Preserve owner on disconnect. Model both outcomes in isolation. Require a choice before opening a shared persistent world to unsupervised players. |
| Returning and late players | One permanent public repair plus personal inspections preserves shared history. Repeatable private repairs let everyone play the original journey but need separate histories. | Use the first option in the fixture. Reset only a fresh test world between first-time playtests. Never reset the live crossing for a newcomer. |

## 1. One valley, one authoritative state

Use seed 42, world `test-01`, zone `valley`, rules and content revision 1. Tick 0 starts dry at the ford with the bridge closed after the flood. One active repair ID owns crate C, a fittings counter, the bridge and the next commission. Never key a repair by a player or party.

| Record | Legal states and identity |
|---|---|
| Repair | `Seeking(C at depot, 0/2, closed) → Carrying(C, owner, claim, provenance, 0/2, closed) → Repaired(receipt, 2/2, open)`. Release returns Carrying to Seeking with the same C and a new claim generation. Repaired is terminal. |
| Participation | Per character and repair, `Observer → Enrolled → Resolved`. Accept at board or workshop. During Carrying, observers can follow progress and wait for release. Late readers after repair go straight to the receipt. Track cache claimed independently. No deadline, party or NPC conversation required. |
| Expedition | One active trip per participant with trip ID, route, checkpoint and optional consumed seal ID. Start at the fork. Finish on return, explicit abandon or repair. A new trip cannot inherit a prior crossing. If a release occurs while others wait at the depot, let enrolled characters there claim C using a still-active completed trip. |
| Inventory | One personal cache entitlement, one clay slot, one fiber slot, one seal slot and one dedicated cargo slot. Cap each at 1. Ingredients and seals are scoped to this repair. Cargo is a projection of the single crate owner. No ground drops, resale, stacking, deletion of held cargo or cross-zone export. |
| Seal | Immutable ID, maker and recipe version. State is held, offered, committed to a crossing, spent or retired. At most one live holder. Only a successful crossing spends it. |
| Inspection | Shared posting absent until repair. Per character `Unseen → Available → Accepted → Checked → Filed`. Preserve receipt and terminal state across repeat visits. |

**Map and motion.** The board, cache, workbench, potter and apprentice are on the town side of a fork. Both trails reach the depot. Only the repaired bridge reaches the far-bank sign directly from town. Gate the sign on an actual post-repair crossing from town. Use separate collision barriers and a server path check. A proximity query through water or a wall cannot skip an edge.

Use integer millimetres and a 30 Hz step. M0 moves along labelled segments with distance clamped to the endpoint. M1 uses a swept upright capsule (radius 350 mm, height 1,800 mm, step 300 mm, max slope 40°) against baked collision with the same route triggers. Cap horizontal travel at 150 mm/tick including diagonals. No sprint, jump, swim, fall damage or body blocking in this fixture. Stop at an invalid edge. Recover out-of-bounds positions to the last legal checkpoint with inventory intact. Require an unobstructed target within 2,000 mm for direct interaction. Each device may highlight farther objects.

### The route decision

| Route | Price and timing at full speed | Recovery |
|---|---|---|
| Ridge | Free, 810 m each way, 5,400 ticks or 180 s. Shelters at 270 and 540 m are permanent checkpoints. | Both directions work in every weather state. Cargo must return this way. Show the next shelter even at low graphics settings. |
| Ford | Outbound only, 405 m including 27 m of water, 2,700 ticks or 90 s before waiting. Requires one seal. Preview maker, cost and flood countdown before entry. | Near bank checkpoint before water, far bank after success. Failure, cancel or disconnect in water restores the near bank and the same seal. |
| Bridge | Closed until commit. Then 45 m or 300 ticks at full speed in either direction. | Both banks remain valid checkpoints. The crossing never consumes a seal or reopens the repair. |

Ford phase = zone tick modulo 450. Safe cue at 0–269, warning at 270–359, surge at 360–449. Show a rising gauge, text, sound and optional haptics. Start on confirmation outside surge. Lock the seal and advance only on forward input. Check surge **before** movement each occupied tick. At full speed an entry at phase 180 finishes on 359. Entry at 181 fails on 360. Holding still can fail. Confirm during surge returns `WaitForEbb` without locking anything. The server commits the far checkpoint, spent seal and trip provenance together. Show a conservative recommended start window of 0–150 for input delay.

Round-trip trail time is 360 s by ridge or 270 s plus waiting by ford. These are traversal budgets. Measure actual time to read, prepare, turn back, hand off, deliver and cross against the 15-minute goal. Adjust distances after playtests.

### Commands and consequences

| Intent | Preconditions and atomic result |
|---|---|
| Read / accept / claim cache | Read the board at any time. Enrol once while Seeking. An enrolled character claims exactly one pair of ingredients at the cache while Seeking. Reject a full slot without consuming the entitlement. |
| Craft | At the bench while Seeking, confirm one clay + one fiber for one seal. Check spare seal capacity, remove both inputs and create one maker-stamped seal in one commit. Preview and cancel have no cost. |
| Offer / accept / decline | During Seeking, two nearby enrolled characters can exchange a held seal. Offer binds recipient, item version and expiry at tick + 900. Lock against competing uses. Accept rechecks visibility, proximity, consent, block status, versions and free capacity. Transfer once retaining original maker. Decline, cancel, expiry, disconnect, leaving range or pickup unlocks it. |
| Start trip / return | Start while Seeking. Require enrollment and the corresponding route cost. The ridge is always available for return. Start the ridge return at the depot and mark it complete only after passing the two shelters in reverse order and reaching town. Turning back before the ford costs nothing. Abandon after a completed ford retains the spent record without creating credit. |
| Pick up C | At depot after a completed outbound trip, with a free cargo slot, compare Seeking and claim generation. First valid command wins. Bind only that trip’s successful ford record, if any, to C. Others see the carrier and ridge home. A different runner’s spent seal never earns this receipt. Cancel outstanding offers and safely return other in-water runners to the near bank with their seals. |
| Release / reconnect | Confirm release while holding C to return it to depot and invalidate the old claim and trip. Keep any consumed seal spent. Require the current owner and claim for release. On disconnect persist the owner, trip and last completed checkpoint. A reconnect resumes there. Under the optional rescue rule, allow a waiting participant at the depot to reclaim after 27,000 zone ticks without a new return checkpoint, with a 1,800-tick warning. Start the timer at pickup, reset only on the first passage of each homebound checkpoint in sequence and publish the deadline to all players. Persist it across reconnects, pause during downtime and serialize rescue against delivery. Reclaim atomically ends the previous claim and binds the rescuer’s completed trip to the same crate. During rescue eligibility, permit enrollment and the free ridge trip even while Carrying. |
| Deliver | At workshop, require current owner, matching claim, completed ridge return and active repair. Consume C, produce and install exactly two fittings, open collision and navigation, publish inspection, resolve participants and write credits, memories and receipt together. Release obsolete locks and retire leftover fixture supplies with an audit reason. A separate attempt after repair reads the public result without new effects. |
| Inspect / file | Crossing sets Available. Accept at far sign. Check the marked far abutment within reach, then file at the town board after walking back. Return a personal inspection record once, with no fittings, maker credit or currency. Cancel before filing to return to Available. |

**Credit rule.** For a winner B, start with B as deliverer. Add the consumed seal’s original maker only when the winning trip used the ford. If B made it, store both roles on one credit. If A gave it to B through another holder, credit A and B only. The potter witnesses the hand-in and reads the maker stamp from the trip record. Store one memory per credited character. Public board shows approved character display names, roles, progress and the follow-up location. Private facts, account IDs and raw conversation stay hidden. A blocked or retired identity renders as “Contributor” without destroying the receipt.

## 2. Authority, persistence and replay

**Wire contract.** Authenticate the session, bind one active writer to a character and increment its session epoch on takeover. Handshake with protocol, build compatibility, world ID, rules/content digests and last received revision. Reject incompatible rules before spawning. Devices supply `Move(axis, aim)`, `Interact(target, verb)`, `SelectRecipe(id)`, `Confirm(offer_or_preview)` and `Cancel(id)`. Map these to the domain commands above. Scripted peers use the same checks. UI focus suppresses movement and combat. Loss of focus or tracking zeros movement and cancels pending input.

- Movement carries session epoch, sequence and requested tick. Admit at most one latest sample per actor per tick, neutral after three missing ticks. Never accept client transforms. Reliable commands carry protocol, actor binding, operation ID, sequence, semantic payload and expected object versions. Bound decoded inputs to 4 KiB per command and 10 interactions/s per character with a burst of 10. Rate-limit before queuing.
- Assign an authoritative execution tick on admission. Within a tick process expiry and committed content changes, movement and hazard checks, then interactions ordered by stable actor ID and sequence, then external decisions by request ID. Tie-break with operation ID. Tick and admission order are recorded. An offer expiring at T cannot be accepted at T. A rescue rechecks the latest checkpoint. Sort all effects by explicit system and event ordinal.
- Return `Accepted(receipt, revision)`, `Rejected(code, current_version)` or transient `RetryLater`. Examples include OutOfReach, Capacity, AlreadyOwned, StaleClaim and PayloadConflict. For authenticated retries, look up (world, character, operation ID) before mutable preconditions. Compare the canonical semantic payload including expected versions, excluding connection, sequence and timing metadata. Same payload returns the stored terminal result, a different one conflicts. A new attempt after correcting a rejection needs a fresh ID. A pending duplicate joins the first result.

**Commit boundary.** One writer per zone. Stage durable changes against the latest committed state. Use the same repository contract with a local SQLite fixture in M0 and PostgreSQL in M2. Keep SQLite strictly in the local harness pending dependency policy review. A PostgreSQL fixture can exercise the contract if the local adapter is excluded. Within one transaction fence the zone epoch, lock affected rows in stable key order, check versions, append events, update projections, insert operation result and durable outbox, then commit. On serialization conflict retry from the last committed revision. On unknown outcome look up the operation before any retry. Use a bounded persistence queue. Hold dependent operations until the prior outcome is known. If storage stalls, pause admission of durable actions and report tick debt. No early success, collision change or speculative reward.

| Uniqueness or invariant | Check at commit |
|---|---|
| Repair and ownership | One row per (world, repair), one C per repair, a single optional owner, monotonically increasing claim. Closed iff installed = 0, open iff installed = 2 and receipt exists. No visible 1/2 state. |
| Effects | Unique (world, crate) delivery, (repair, character) credit, (NPC, character, receipt) contribution memory, (repair, follow-up kind) posting and (posting, character) inspection. Scope every key to its world. |
| Conservation | Nonnegative checked integer quantities. Post from source to holder to sink per item kind. A recipe consumes inputs into a recipe sink and draws outputs from a bounded recipe source. Fittings post +2 produced and −2 installed, leaving zero tradable stock. Balance per asset including sources and sinks. |
| Delivery to views | Outbox keyed by (world, revision, ordinal). Consumers deduplicate before UI, audio or replication. Retry unacknowledged publication after restart. Apply a whole revision or request a fresh baseline on gaps. |

**Replay.** Use one CPU-only simulation crate and explicit fixed schedule. Pin the toolchain, features, physics insertion order, build ID, initial state and content bundle. Snapshot every 300 ticks and at clean shutdown. Persist the ordered admitted input stream, accepted external decisions, disconnects, promotions and committed event tail with a verified high-water mark. Rebuild from the last valid snapshot and apply each committed change once. Separately rerun recorded commands with recorded external inputs and compare emitted changes. Never feed generated effects in twice.

Encode canonical state with fixed-width little-endian integers, length-prefixed UTF-8, explicit enum tags and sorted stable IDs. Exclude renderer handles, wall clock and socket IDs. Include quest and inventory versions, pending reservations, deadlines, NPC state, future inputs, RNG counters and collision state. Reject nonfinite physics values, normalize signed zero and encode required floating values by fixed-width bits. Hash with BLAKE3 each tick. Match the same build first. Keep platform parity a separate result. A missing tail or digest mismatch stops recovery at the last verified revision for diagnosis.

### Network and scale

- M2 uses Lightyear UDP/netcode and a single Replicon path. Send owner input at 30 Hz, near poses at 15 Hz and distant poses at 5 Hz. Predict local movement only. Keep 120 ticks of input, acknowledge by sequence, restore the authoritative pose and replay later input. Render others three ticks behind, freeze after six missing ticks and request a baseline on overflow. The local headset camera follows local tracking throughout correction.
- Hash cells by (zone, floor(x/32 m), floor(z/32 m), floor(y/8 m)). Include adjacent height bands and all cells touching the search radius. Enter at ≤48 m, leave beyond 64 m. Evaluate on cell changes and every third tick. Filter by visibility and access before serialization. Always deliver the owner’s state and zone-wide bridge revision. Party membership grants objective progress only. Spawn from a baseline before deltas and tombstone on exit. Ignore older generations on reentry.
- Reconnect from a fresh authenticated session. Fence the old epoch, fetch the baseline, resolve pending operations by ID and rebind UI. Duplicate login cannot create two actors. Form a two-person party by invitation and explicit consent. Either player may leave at any time. Dissolving it changes no inventory, provenance or credit. Mute and block suppress invitations, offers and social messages. Keep unsolicited voice and public chat disabled in the fixture.
- M3 transfer freezes the source at T and stores a unique transfer, snapshot and current owner epoch. Prepare destination read-only. Atomically change owner and increment epoch, then activate destination. Before commit resume source on failure. After commit only the destination recovers. Reject stale source writes. Deny a transfer with active valley cargo, crossing or offer, and explain how to finish or cancel it.
- Exercise 0/80/180 ms RTT × 0/1/5% loss with duplicate delivery, reordering and reconnect. Require convergence within 60 ticks of a healthy baseline and zero duplicate effects. Record queue age, retry count, corrections, bytes per channel per player and baseline time. Run 100, 500 and 1,000 connected bots separately for 60 minutes each, clustered and dispersed. Report visible counts, CPU, RSS, storage latency and p99 tick work <33.3 ms with no growing debt. Stop scaling on first failure and retain the trace. Connected bots alone establish no player capacity.

## 3. NPC dialogue, knowledge and decisions

Each NPC has a stable identity and profile, home, schedule, needs, goals, commitments, sparse directed relationships and an event-indexed memory. In M0 keep both on duty at their posts. The cautious potter prioritizes an outstanding promise. The curious apprentice prioritizes a timely warning. A resident cannot recall an event simply because it is in the server log.

| Trigger | Legal choices | Required evidence |
|---|---|---|
| Ask potter before repair | Explain fittings or promise to install both upon delivery | Current repair and one reserved workshop obligation keyed by repair. Repeated promises reference that obligation. Delivery works even if nobody asked. |
| Ask apprentice | Explain ridge, warn of surge or admit uncertainty | Known route facts and current pulse. A named attribution requires sight of delivery or a recorded report from the potter. |
| Return after repair | Recognize this contributor, explain open bridge or direct to inspection | Exact character and receipt for personal recognition. Public board facts suffice for generic directions. |
| Tell apprentice | Record a sourced report once | Potter and apprentice in conversation range, committed receipt, sender and learn tick. Preserve the distinction between hearing and witnessing. |

**Inference boundary.** For one request per actor, send the NPC profile, current interaction, up to eight relevant permitted memories, up to four server-generated legal choices, request ID and state revision. Start at 1,024 input and 48 output tokens, 32 queued jobs per zone and a 2 s end-to-end deadline. Alternate foreground jobs with the oldest background job every eighth dequeue. Allow only a listed intent, known evidence IDs and a short localized line variant with typed slots in the first fixture. The model selects both action and phrasing. Free prose needs a separate quality and privacy evaluation. Never accept model-authored quantities or facts.

Recheck revision, evidence, visibility, language keys and preconditions on return. Expiry, saturation, unavailable model, stale context or invalid output selects an authored response from the **current** legal set, or closes the conversation if out of range. Discard late replies. Record the applied decision tick, choice, line, evidence IDs, validation result, fallback reason, model/tokenizer hashes and prompt version. Retain no raw private chat in public traces. Replay reads the record without inference.

Keep 32 recent ordinary episodes per NPC plus durable promises and contribution references. Resolve conflicting reports by direct evidence, then newer sourced report, then stable event ID. Propagate remote facts only through recorded travel and delivery. Sleep distant residents until their next scheduled event. Replay due events in time and ID order on activation with a bounded catch-up queue. Never drop an outstanding obligation.

M0 real-model smoke covers both NPCs before and after repair, unknown contributor, contradictory report, stale reply and timeout. Require a valid real decision and dialogue for each, zero leaked facts, zero invented awards and repeatable offline playback. Report valid-choice and fallback counts, p50/p95 latency and peak memory separately. Before release enumerate every spawned archetype including temporary and dormant residents. A permanently scripted path fails even if a fallback sounded convincing.

## 4. Reversible encounter and progression

**M1 optional training clearing.** Enter alone from a safe branch with no cargo, pending exchange or active crossing. Exit always returns to the entrance. No repair prerequisite, PvP, durability loss, loot or lasting stat changes. Both controls drive the same server timeline. Compare completion, missed cues, accidental target changes, controller comfort and ability to explain a loss.

| Rule | Proposed value in simulation ticks |
|---|---|
| Shared opponent | One training spirit, 60 HP, 6 m leash from its marker. Approach at 60 mm/tick until within 2 m. Telegraph for 30 ticks, check a 2.5 m frontal 90° sector once for 20 damage, recover for 45 ticks, repeat. Lock direction when the warning begins. |
| Character | 100 HP, 600 stamina (decision #5). Regeneration starts after 30 ticks without spending. Its rate on the 600 scale is open (it was 1/tick on a 100 scale). No overheal or negative values. Use shape, caption and sound for warning, contact and recovery. |
| Action | Aim manually. Strike has 6 startup, 3 active and 12 recovery ticks. Hit once per activation within 2.5 m and a frontal 90° sector for 10 damage. Queue in the last 6 recovery ticks for the next combo step, 10/10/15 damage, then reset. |
| Hybrid | Cycle visible targets within 8 m by angle, distance and ID. A selected strike turns the avatar toward its target at startup, without moving the camera. Same timings, contact checks and combo damage. Lose selection on occlusion or leaving range. No automatic pursuit or attacks. |
| Evade | From ready or the last 6 recovery ticks spend 180 stamina (decision #5). Move up to 1.5 m over 10 ticks with collision. Invulnerable during offsets 2–7 inclusive, then 12 recovery ticks after motion. No queued strike survives the cancel. |
| Outcome | Resolve movement, then collect simultaneous contacts from living actors, apply summed damage clamped to zero HP, then test defeat before victory on ties. End on defeat, victory, disconnect, exit or leash break. Reset both actors and timers. Prevent repeated contact events for one activation. |

Start ready. After recovery, return to ready. Evade cancels a queued combo. The server timestamps starts, denies overlapping actions and checks current poses. No lag rewind for this PvE test. Record inputs at each timing boundary. A 6-tick startup entered at T first connects at T+6. Missing, evading or getting interrupted awards nothing. Cosmetic motion and model output never decide contact.

**M3 progression experiment.** The public receipt and inspection are the only M0 advancement. Later, one distinct completed contract gives one practice mark per credited role, unique by character, contract and role. Three maker marks unlock a cosmetic stamp, three delivery marks unlock a route journal. No power increase or gate on essential routes. A second submission of the same contract grants nothing. Show the next unlock and provenance on the workbench. Guilds may pool contributions to a separate public project only through signed deposits. Leaving preserves past credits. No shared withdrawal or guild-exclusive route in the trial.

## 5. Generating a world that remains playable

**Content contract.** M0 accepts one local JSON bundle. Require schema, generator, rules and revision numbers, seed, parent digest, provenance and license manifest, namespaced IDs, dependencies, locale fallback keys and hashed assets. Define regions, cells, sockets, traversal modes, landmarks, NPCs, factions, recipes, objectives, encounter budgets and event tables. Each transition names source, intent, typed predicates, bounded effects and destination. Permit only explicit operations such as reserve, consume, transfer, install, remember and publish. No executable fields or remote references.

1. Parse up to 4 MiB, depth 32, 4,096 records and 32 outgoing edges per node. Reject duplicate keys, unknown fields, path escapes, invalid IDs, unresolved references, nonfinite numbers and missing fallbacks. Use local schema plus typed deserialization. Compile an immutable normalized bundle with a canonical digest.
2. Start with authored mission constraints. Derive independent streams by hashing length-prefixed world seed, generator version, epoch, region, signed cell coordinates, subsystem and stable object ID. Use ChaCha12 and unbiased integer rejection sampling. Reserve cross-border objects to the lexicographically first cell. Bake weather, elevation, drainage, habitats, roads, settlement and collision before nav. Match shared edge samples, river outlets, road sockets, cave levels and portal endpoints across neighbors. No runtime geography rerolls.
3. Bake a walk graph for each supported body and mode. Search the product of location, inventory, world flags, checkpoint, quest state and hazard phase. Include waiting, disconnect recovery and cancellation. Require a free ridge trip, a legal ford trip, a loaded return, no early bridge bypass, inspection access after repair and a route home from every reachable nonterminal state. Validate the two-actor handoff separately. Reject a proof exceeding 250,000 states per scenario as inconclusive. Report seed, failing transition and shortest witness. Try at most eight generated layouts, then use a validated authored layout or retain the prior world.
4. M3 varies one shortage and one route per revision. Example B keeps the repaired bridge and requests two clay for roof tiles. A renewable bank node grants one unit per trip. The workshop accepts one at a time against remaining demand. Use a separate contract slot and retire any unneeded surplus at closure with notice. Reserve on hand-in, post each unit once, close at two and show both makers or gatherers by actual contribution. Keep access to the prior inspection. Never reuse the original starter cache as a renewable node.
5. For a dungeon, pin the accepted definition per expedition. Generate entrance, visible key, locked room and exit before decorative branches. A party pickup sets a shared instance flag. Disconnect cannot remove the key. Always allow return to entrance. Use the training encounter envelope initially, one opponent at a time. Completion grants at most one nontradeable badge per character and definition through the receipt path. Reject a key behind its own lock, a one-way trap or an inaccessible exit.
6. For promotion, generate outside the tick from a committed revision. Preview the before/after map, reachable paths, costs, obligations, changes and cause. Require recorded reviewer approval and verified manifest, digest and parent. Apply a unique delta once at a tick boundary. Revalidate occupied cells and active contracts immediately before changing them. Retain previous definitions for active instances. If no safe migration exists, defer. On failure restore definitions by a new inverse delta and use compensating postings for committed goods. Keep earned credits and promises. Reject a stale branch after reversal.

### Factions, settlements, trade and balance

Use one world step per 1,800 zone ticks. Advance only during simulated time, including scheduled unloaded-region jobs. Record interventions and catch-up events. Weather rotates through a seeded schedule at step boundaries. Weather changes presentation in the first valley. Only the explicit pulse changes ford safety.

| System | Proposed repeatable rule and rejection case |
|---|---|
| Factions | Two groups, growers and potters, track stock by resource, demand, route cost and outstanding obligations. Each step compute unmet units = max(0, demand − available − inbound). Highest unmet units gets the next unreserved shipment, then lowest path cost, then stable ID. Record the losing claim. Never redirect a promised shipment. |
| Conflict and growth | Three consecutive unmet steps open one relief commission per faction and resource. Resolve on delivery. Three steps with ≥4 surplus units fund a visible stall costing four. Three steps with ≤1 surplus suspend new orders. Reset counters outside the band. No forced PvP, removal of occupied homes or orphaned commissions. |
| Supply and prices | Keep the first repair currency-free. In the M3 trade fixture give town treasury 100 integer tokens once. Post at most one order for two units at 5 each, escrow 10, pay 5 per accepted unit and release unused escrow on cancellation. Cap total payout at funded stock. No vendor buyback. Bind offers to price, quantity, owner, version and 900-tick expiry. Recheck both capacities and balances at acceptance. |
| Cancellation | Before delivery release reservations once. After partial delivery retain paid units and release remaining escrow only. If a giver moves or becomes unavailable, let the board honor the same contract ID and terms. If a migration cannot honor it, return reserved goods or compensate via a unique ledger entry before activation. |
| Rewards | For initial generated encounters require HP 1–60, incoming single hit ≤20 and minimum interval 75 ticks per opponent, no stacking status or random currency. Check worst-case sustained incoming DPS ≤8. Roll one ordered loot table with integer weights totaling 10,000 including no-drop. First table gives a bound cosmetic at 1,000 and nothing at 9,000, once per eligible completion. Persist the roll. |
| Exploit checks | Reject negative quantities, overflow, unfunded obligations and recipes yielding positive net currency or scarce materials from repeatable free cycles. Enumerate bounded fixture inventories, recipes, prices and resets. Fail closed on unbounded production outside declared sources. Test two actors accepting the last unit and cancellation racing payment. |


## 6. Presentation, devices and diagnostics

| Spec area | Proposed first implementation and exit test |
|---|---|
| Avatar and rig | Import one original VRM 1.0 avatar and VRMA clip. Check provenance and metadata, humanoid mapping, metre scale, rest pose, finite transforms, skin weights, expression targets and collider references. Reject remote buffers, missing required bones, >128 bones, >32 materials or textures above 4096² in the first fixture. Keep the original source. Validate GLB props independently. |
| Cel shading | Apply linear-space stepped lighting with derivative-smoothed transition, face-specific shade control, restrained rim and one expanded hull. Target 1–3 px silhouettes at 1080p. Test front, profile, backlight, rain, dusk, transparent hair, lashes, blink and mouth shapes. Preserve author material parameters. Avoid double outlines. Capture shader and asset hashes, camera, backend and driver. Flag missing silhouettes, gaps >2 px or >5% mean luminance drift on the same reference mask for review. |
| Animation | Blend idle/walk/carry from speed, apply upper-body interaction, gaze and expressions, then foot and hand IK, then cosmetic hair springs. Clamp reach, reset on teleport, cap spring catch-up at four substeps. Start skirts with authored clips. Compare separate cloth only if clipping remains visible. No root motion authority. Check foot drift <5 cm per planted interval and hand error <5 cm at the bench on the reference rig. |
| Crowd and terrain | Start within 12 m at display cadence with springs, 12–32 m at 20 Hz without springs, 32–64 m at 10 Hz with reduced bones and materials, with 2 m hysteresis. Keep local avatar and dialogue partner at full quality. Stream near collision before traversal. Trial distant forest impostors past 100 m. Evict least-recently-used nonessential textures above a provisional 512 MiB texture pool. Keep route cues resident. |
| HUD and audio | Show cost, route time, maker, ownership, current objective, pending commit and rejection reason. Offer captions, icon plus text, scalable type, controller focus, remap, left-handed mode and independent audio buses. Use one mixer. Cue flood warning and completion by event ID. Crossfade town/field music over 1 s. Reconnect renders current state without replaying the fanfare. |
| Desktop and XR | Complete Windows and Linux first using mouse/keyboard and controller. Support first-person and external desktop views. Use a separate stereo sample for the same offer/confirm flow. Tracked reach and comfort teleport follow the same server path, elapsed travel and hazard checks. Provide seated calibration, snap turn, smooth option, recenter, personal space and immediate exit. Never replicate raw room or eye data. |
| Performance | At 1080p test the fixed route with one and 40 visible avatars. Record CPU/GPU p95 and p99, missed frames, RSS, VRAM, hardware, drivers and incremental build time. Target 60 FPS and p95 frame ≤16.67 ms. On headset measure both eyes together against the selected runtime period, including reprojection. Require real hardware and full login-to-logout play before a VR claim. Broader device gates remain in the [device matrix](./OSS_LANDSCAPE.md#devices-and-xr). |
| Inspection | Local development only. Paginate at 100 records, depth 4, cursor tied to revision. Filter logs by tick, actor and component. Return a job ID immediately for a playtest, poll queued/running/complete/failed/cancelled. Include seed, build, rules, tick, input focus, replay reference, RNG counters and state hash. Step, diff and rewind operate on a private replay copy. No live world mutation or private NPC text in public traces. |
| Build and publication | Compile separate native client and CPU-only headless targets. Check resolved features, duplicate ECS versions, GPU/audio dependencies on server, notices and lockfile. Shader reload is client-only. Content reload goes through validation and promotion. Record asset source, license, author, revision, digest, changes and rights. Ship the project license, NOTICE and THANKS with adaptations. Preserve a reproducible offline fixture after pack acquisition. |

## 7. Acceptance checklist

These are required observations for the proposed experiments. No row is a test result. Save build, platform, versions, seed, input trace, expected and observed revision, digest, first divergent component and artifact hashes with each run.

| ID | Exercise | Required observation |
|---|---|---|
| M0.1 | Solo ridge, solo crafted ford, A → B ford, failed ford then ridge | Respectively B only, B with both roles once, A maker plus B deliverer, B only with seal unspent at return. All end with one receipt, 2/2, open, one posting. |
| M0.2 | Offer expiry exactly at 900 ticks, full recipient, decline, dual acceptance, disconnect mid-water, start phases 180/181/360 | No double holder or lost input. Crossing succeeds, fails, or refuses entry respectively. A failed attempt preserves the original seal. |
| M0.3 | Concurrent pickup, loser with a different maker, old claim after release, owner reconnect, rescue racing delivery | Only the winning trip sets credit. No duplicate C, stale delivery or implicit forfeiture on disconnect. Test rescue only in its separate variant. |
| M0.4 | Replay identical operation, reuse ID with changed payload, new delivery ID, restore before and after commit | Original result, conflict, existing public receipt, then equal state at the same tick. Run at least 10,000 ticks and through the entire loop. Offline replay needs no model or network. |
| M0.5 | Real inference and recorded playback, absent apprentice, reported event, stale decision | Both profiles use real decisions. Apprentice knows only evidenced facts. Matching playback digest, no duplicate witness. |
| M1.1 | Five fresh desktop players with both routes available | At least four finish within 15 minutes and at least four explain the tradeoff and cause unaided. Record first choice, reversals and next action. |
| M1.2 | Render captures, both control styles, tracked and desktop handoff | Review contact and visual thresholds above. Same legal commands across adapters. Report untested devices separately. |
| M2.1 | Two real clients split tasks. Drop reply after database commit, stop server, reconnect both plus a newcomer | Same revision and receipt. Partner explains maker credit. Newcomer finds and files inspection. No repeated payment, credit, memory or cue. |
| M2.2 | Loss and density matrix, AOI boundary at negative coordinates, stale packet after reentry | Correct baseline, no private data, converged state and measured cost at each population. |
| M3.1 | Seeds 0–999 under two job orders, deliberate blocked ridge, broken seam, invalid reward cycle, active promise, stale delta | Equal normalized output per accepted seed. Reject bad cases with witnesses. Track fallback count separately. Demonstrate one real later change and inverse with earned history intact. |
| M3.2 | Kill either zone around handoff commit, duplicate transfer, dormant NPC wake, partial order cancellation | One writer, one owner, preserved obligations, balanced stock and escrow, no repeated payout. |

**Readiness boundary.** M0 can be specified with no title or combat decision. A shared public trial still needs the abandoned-crate and repeatability decisions. Actual builds, real inference, playtests, performance, hardware coverage, moderation operations and distribution clearance each require their own evidence.
