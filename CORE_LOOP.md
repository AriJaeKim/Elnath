# Core loop · The flooded road

Prototype proposal for [M0–M3](./SPEC.md). Names, quantities and timings are playtest values.

**Notice a need → choose a route or trade → prepare → recover supplies → fulfill a commission → see the settlement change → take a new commission.**

The reason to come back is that the next trip starts from a place players helped change. A newcomer should be able to see the repair and learn who contributed. A player who prefers crafting should have a way to move the world forward.

## First 15 minutes

| Beat | Player decision and feedback |
|---|---|
| 0–2 min · Read the town | A flood breaks the footbridge. The commission board shows what the town needs and which crossing is closed. The potter explains the materials and promises to make fittings. The apprentice points out the short ford and the longer ridge trail. |
| 2–4 min · Prepare | Pick the ridge with no supply cost, or craft a marked survey seal from one clay and one fiber to take the ford. Show the tradeoff before the player spends anything. With two players, one can craft while the other scouts. A solo player can do both. |
| 4–10 min · Recover the crate | The ford saves travel outbound but has a visible flood pulse. The ridge takes longer and has marked shelter. Both routes lead to the same supply crate. Return with it along the ridge. The first hazard uses movement and timing so the slice can run while the combat decision is open. |
| 10–13 min · Deliver | Bring the crate back to the workshop. The potter accepts it, remembers the contributor and records any seal maker separately. The board shows the delivered materials, credits and repair status. |
| 13–15 min · Use the change | Cross the repaired bridge to discover the next commission. A second player who joins later sees the open crossing and the public contribution record. The potter recalls a contributor when that character returns. |

## Paper fixture

- One valley, one workshop, two NPCs, one crate, two routes and one bridge. One known seed for the first replay. M3 gives the same scenario multiple validated seeds.
- The board starts at **0/2 fittings** and the bridge is **closed**. A starter cache has one clay and one fiber per participating test character. Crafting a seal consumes both and records its maker. A player can hand a seal to a nearby consenting partner. The server transfers ownership and keeps the maker ID. The ford consumes the seal on successful passage and preserves its provenance in the expedition record.
- A failed ford crossing returns the player to its near bank with the seal and carried items intact. The player can retry or take the ridge. Disconnecting preserves the crate owner and the last completed checkpoint. There is one crate in the scenario and one settlement repair.
- Delivering the crate yields exactly two fittings and opens the bridge in the same committed transition. Record the deliverer and any distinct seal maker. The potter stores one witnessed contribution per credited character. The apprentice's personal knowledge comes from a recorded event they witnessed or were told about.
- The open bridge publishes a follow-up inspection commission on the far bank. The first repair receipt remains readable. Revisiting the board or repeating the delivery shows the existing result. No further fittings or repair credit come from that crate.

| Run | Expected result |
|---|---|
| Solo ridge | No seal or maker record. One delivery, two fittings, one credited character and one open bridge. |
| Two-player ford | A crafts and B uses the seal and delivers. One seal consumed, two fittings, A credited as maker, B as deliverer and one open bridge. |
| Failed ford, then ridge | Failed crossing keeps the seal. Ridge completion credits the deliverer. An unused seal gives no repair credit. |
| Repeated delivery or restart after commit | The same operation returns the original receipt. A new operation for that crate cannot produce a second receipt. The follow-up commission and each earned credit still exist. |

## Simulation contract

Give the headless zone one command interface for keyboard, controller, XR and scripted actors. Submit typed intent with actor and target IDs. Return a rejection or events and a receipt. The view exposes route costs, the active objective and committed consequences. Keep renderer entities, input devices and network transport outside the rules.

The server checks identity, ownership, proximity, prerequisites and current state before it changes anything. Give crate pickup a single winner. Bind durable idempotency to the authenticated actor and operation ID and reject reuse with a different payload. Also constrain delivery by crate ID so two distinct operations cannot claim it. Persist crate use, repair, next commission, credits and NPC memories as one operation. Acknowledge and replicate after commit. Replay from the seed, rules and content versions plus the ordered event stream. It includes recorded NPC decisions, so replay can run offline.

The potter and apprentice get distinct profiles, witness histories and legal decisions. The potter can offer a conditional promise backed by the commission state. The apprentice can warn about the flood or explain the ridge based on known facts. A small model selects among validated options and supplies dialogue outside the tick. World state determines inventory, credit, prices and repair. The authored timeout response uses the same legal options. See the [NPC evaluation and release gate](./OSS_LANDSCAPE.md#small-model-deployment-and-release-gate).

## Build and evaluate

1. **M0 · Complete the loop headlessly.** Encode the fixture as validated content. Run each row above through the same command interface with stable IDs and a fixed 30 Hz schedule. Save at a checkpoint, restore and compare final canonical digests. Repeat accepted inputs and contest crate pickup. Exercise both NPCs with real inference in a separate smoke and retain recorded decisions for replay.
2. **M1 · Make the choice readable.** Build the same valley in Bevy with original blockout assets, one cel-shaded avatar and clear route cues. Run an isolated XR interaction experiment against the same intent contract. Verify one full desktop trip before making more content.
3. **M2 · Make the change shared.** Two real clients split the work, then a reconnecting observer reads the committed revision. Test a client drop around acknowledgement and stop the zone after database commit but before reply. Compare both client views to the restored server and check that there is still one repair. Profile larger crowds only after that passes.
4. **M3 · Make the loop repeatable across seeds.** Use the same content schema to vary routes and shortages. Reject seeds that strand a commission, hide the only route or leave the valley unreachable after a revision. Demonstrate a later change without removing earned credit or breaking outstanding promises.

Run five first-time desktop playtests in M1 with both routes available. Use a provisional pass of four completions within 15 minutes and four players who can explain the route tradeoff and why the bridge opened without guidance. Record time to first choice, where players turn back and what they choose to do after crossing. In M2, observe whether the second player can identify what their partner contributed and whether the newcomer can find the next commission from the repair itself.
