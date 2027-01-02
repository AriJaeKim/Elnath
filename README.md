# Elnath

Elnath is an open-source anime MMO in early development. Players rebuild settlements together. The world keeps a record of who helped and what changed.

## The flooded road

A flood has cut off the far bank. Take the long ridge trail or craft a seal and time a crossing at the ford. Bring the crate back to the potter. The bridge opens, the potter remembers the crew, and a new commission appears across the river.

## Play in a terminal

Use Rust 1.97.1 or newer with Cargo. From the repository root, run

```sh
cargo run --locked -p elnath_sim
```

This is an offline prototype. Travel runs at 30 simulated ticks per second and skips ahead between decisions. Type one command per line. The board suggests the next move. Use `help` to see all commands, `potter` or `apprentice` to talk in town, and `quit` to leave.

For a single movement tick, type `move 90 0 -120`. The three numbers are X, Y and Z displacements in millimetres. Y points up. Each step is limited to 150 mm. Rapier keeps the player within two metres of the current interaction point. Route commands still handle long trips and reset the local position on arrival.

**Solo ridge route**

```text
join
ridge
pickup
home
deliver
cross
inspect
check
cross
file
```

**Ford route with two players at one keyboard**

Start a separate valley with `cargo run --locked -p elnath_sim -- ford.save`. Have A type `join`, `cache`, `craft`, then `switch`. B types `join` and switches back. A types `offer` then `switch`. B can now `take` the seal, approach the `ford`, wait for `ebb` and `wade`. Continue from `pickup` above. Switch back to A and ask the potter who made the seal.

Try `wait 181` between `ebb` and `wade`. The surge catches you one step short. Keep the seal and retry, or go `home` and take the ridge.

**Let another player finish**

Only the carrier can give up the crate. Type `release` to preview the change, then enter the numbered command shown on the board (for example, `release 1`). The crate returns to the depot. A partner waiting there can pick it up immediately. If you give it up at the depot, go home before making a new trip.

Quitting keeps the crate with its carrier. Releasing it ends that trip and keeps any used seal spent. The potter credits only the final delivery and the maker of a seal used on that trip.

## Inspect a CPU playtest

Run the seed 42 two-gather fixture or save the example below as `plan.json`. Each command runs two fresh simulations of region (0, 0) and compares their final BLAKE3 digests. The operator uses no desktop, network or save file.

```sh
cargo run --locked -p elnath_net --bin elnath_cli -- --inspect-builtin
cargo run --locked -p elnath_net --bin elnath_cli -- --inspect-playtest plan.json --out report.json
```

```json
{
  "seed": 8,
  "max_ticks": 3,
  "steps": [{"tick": 2, "inputs": [{"Move": [30, 0, 0]}]}],
  "hierarchy_ticks": [0, 3],
  "log_ticks": [1, 3],
  "filter": {"actor": 0, "kind": "move", "min_tick": 1, "max_tick": 3},
  "cursor": 0,
  "limit": 2
}
```

- Supply `seed` (unsigned 64-bit), `max_ticks` (1 to 3600 at 60 Hz) and `steps` in a JSON object up to 256 KiB. Optional `actors` is 1 to 4, default 1. Step ticks strictly increase from 1 through the tick budget. Each step supplies one or more `RegionIntent` values in actor slot order. Missing ticks and trailing actors idle. To hold a task, repeat the input on consecutive ticks.
- Each probe list is optional and strictly increasing, with at most 32 probes combined. Tick 0 observes spawn. Later probes follow the committed tick. Hierarchy pages show region metadata, actors, residents, buildings and active commissions in slot order. Logs contain one receipt per explicit accepted input, ordered by tick then actor. Optional filters combine inclusive tick bounds, actor slot and kind (`move`, `greet`, `help`, `gather`, `craft`, `gift`, `use_item`).
- All pages use the same zero-based `cursor` (default 0) and `limit` (default 100, clamped to 1 to 100). Repeat the plan with a page's `next_cursor` to continue. Past the end, `items` is empty. A null `next_cursor` ends pagination.
- Version 1 JSON includes `tick`, `state_hash`, `replay_verified`, `receipt_count`, `by_kind`, `hierarchy` and `logs`. Omit `--out` for stdout. File output requires a new path. Duplicate keys, unknown fields, invalid inputs, replay mismatch or file errors exit nonzero.

## Generate and preview a region

```sh
cargo run --locked -p elnath_worldgen -- 42 -1 0
cargo run --locked -p elnath_worldgen -- --nav 42 -1 0
cargo run --locked -p elnath_client
cargo run --locked -p elnath_client -- --smoke target/smoke
cargo run --locked -p elnath_client -- --qa-suite target/qa
cargo run --locked -p elnath_client -- --qa-holdout target/holdout
cargo run --locked --release -p elnath_client -- --render-qa /tmp/elnath-render-qa
cargo run --locked -p elnath_client -- --avatar "path/to/local.vrm"
```

The generator writes a JSON bundle to stdout. Add `--nav` before the seed (`--nav SEED [X Z]`) to write that region's offline navigation grid instead. Pass an unsigned 64-bit seed and optional signed region X and Z coordinates. Both coordinates default to zero. Each region covers 128 metres per side. Its 65 by 65 samples include shared borders. The BLAKE3 digest covers the compact JSON encoding of the typed `region` field, including generator and schema versions.

The default solo desktop client runs seed 42 at (0, 0) at 60 simulation ticks per second. Walk with WASD, jump with Space, orbit with the left/right arrows and zoom with up/down. The arrows move the gameplay camera only while gameplay owns the keys, not while a panel, Photo mode or the K customizer is open (in the customizer they move its own view). Press **F1** to cycle from the list of controls to the photo and sound keys to closed. The card leaves out the solo-only keys in connected play and closes when the K customizer opens. Within eight metres, the nearest resident’s card shows their profile, current goal, greetings and favours. Within two metres, press E to greet them. Press E again to help.

Stand still and hold F to gather. Within 1.5 m of a cottage, press R to cycle between a pot (clay + reed), herbal tonic (reed + clay) and wayfarer ration (two reeds). A forge makes blades (ore + reed). Hold C to make one item. Walking or releasing early cancels progress. Repeat one recipe to earn Masterwork at level 3 with a streak of 3, then Legendary at level 5 with a streak of 5.

Press either **Shift** to dodge up to 1.5 m along your walk, or straight ahead when standing. It works only on the ground. A dodge costs 180 of 600 stamina and takes about 0.7 seconds. You can walk again after the first third of a second, but do nothing else until it ends. The bar above the work panel shows what is left. Stamina starts refilling one second after the last dodge starts. For a tenth of a second after you walk off a ledge you can still jump. In connected play the dodge starts when the server answers, and the bar is not shown.

A practice dummy stands 6.5 m behind the spawn point. Walk back with S, then turn to it with A. Face it within 2.5 m, then press **J** for a light strike (10 damage) or **N** for a heavy strike (15). **H** makes the dummy raise or lower its shield. The shield covers its front half and lets a quarter of the damage through, so walk behind it to land a full hit. Both sides freeze for a few ticks on contact. A panel shows the dummy's health out of 60 and the last result. At zero it falls, then stands up restored after two seconds. The dummy exists only in solo play on this client. Its health and guard are never saved. Away from the village, J and N strike for real and H raises your own guard, in solo and connected play.

Press U to use the newest tonic or ration. A tonic halves gathering time for three harvests. A ration halves crafting time for three crafts. Finish each dose before taking another of that type.

Check the nearest resident's order and minimum quality. Press G within 2 m to gift your newest craft. A matching gift fills the order once per resident per day, earns bonus trust, reputation and skill practice, and gives the resident a story to share at the plaza. Other gifts still leave your pack.

In seed 42, try clay at the plaza, ore near X 48 Z 58 and reeds near X 64 Z 70. Return to X 72 Z 56 for a cottage or X 72 Z 60 for a forge.

A day lasts four minutes. The sky, sunlight and fog follow the same clock and weather as the residents. Watch for gatherings at the plaza and trips home during storms. Buildings have no interiors. Keep walking outward at a border to enter the next region. The HUD shows the new coordinates. When the last actor leaves, the region sleeps until someone returns.

Use `cargo run --locked -p elnath_client -- --save ../valley.save` to start or resume a solo world. For multiplayer, add `--save ../zone.save` to the server command only. The server also writes `../zone.save.seats`, so an action that a player's client repeats after a restart does not run twice. Back up the save and its seat file together. A third file, `../zone.save.mark`, records the pending generation before either file changes and the committed generation afterwards. On restart the server completes a pending mark only if the world, generation and atlas hash match. Otherwise recover the matching files or confirm a valid backup with `--restore-backup`. Move it with the save, but leave it out of backups: it is how the server notices that an older pair was put back. Use one process per file and an existing parent directory. Saves contain the seed, actor state and region changes. They are separate from flooded-road journals.

To move a one-seat solo save to the server, stop both programs. Run `elnath_server --import-solo --save ../valley.save` once, then start the server with `--save ../valley.save`. Repeat the import after playing solo again. Keep the matching server mark with an existing server history when importing changed solo progress. Import leaves the atlas untouched and keeps the newest seat numbers across solo play. A missing seat file starts a fresh history, so restore both files from backup if a server lost its seat file.

The seat file also names the world with a random id and counts its commits as a generation. The server prints both at startup. It refuses a save older than its `.mark` file, and a save that has a world id but no `.mark` file until you start it once with `--min-generation <n>`. `--world-id <id> --min-generation <n>` also refuses another world or an older copy when the `.mark` file was rolled back too. To serve a backup on purpose, restore the save and its seat file together and run `elnath_server --restore-backup --save ../valley.save` once. The save keeps its bytes and its seat numbers, and continues as a new world with a new id at generation 1.

Existing saves supply the seed and seat count. Explicit server options must match. Checkpoints run on startup, every five simulation seconds and on exit (Ctrl+C for the server). A server checkpoint that would change nothing keeps the current generation. A forced shutdown can lose changes since the last checkpoint.

Run from the workspace root to load [Yura](assets/avatars/README.md#yura), the original MIT default avatar, and the shared idle clip. Residents and other online players wear Aster, the original traveler. To play as Aster, pass `--avatar assets/avatars/traveler-layered.vrm`. Use `--avatar` for any other trusted, self-contained local VRM 1.0 file. Only the player changes. A matching sibling `.vrma` file takes priority over the bundled motion. Keep private models outside the checkout. A missing override falls back to Yura, then to Aster. Without either file the client uses procedural stand-ins. Malformed files can fail to initialize.

Press **B** for Civics. Use **Up / Down** to focus a row and **Left / Right** to change its selection. On Notices, use **Page Up / Page Down** to cycle pages of four and **Enter** to toggle details. On a controller use **West**, the D-pad, the shoulder buttons and **South**, respectively.

Press **F2** for environmental sounds, **F3** for movement, **F4** for crafting or **F5** for warnings. Each key mutes or restores its group for this session. Hold **Delete** or **Insert** with it to lower or raise the level by five percentage points. Hold both to reset and unmute that group.

Press M to mute or restore local sound, including optional voice playback. The controls strip shows the current setting. Walk or jump to hear footfalls and impacts. Finishing a gather, craft or commission plays a distinct cue. So does a light strike, a heavy strike or a blocked strike on the solo practice dummy. Wind and rain crossfade as the weather changes, with a level for each of the four weathers. Lanterns light the plaza and forge at dusk. Hidden captures suppress procedural playback.

Press **T** in solo play to drink tea. The traveler sips from a cup every few seconds until you press T again. Moving, jumping, dodging, opening the customizer or pressing E, F, C, G, U, J, N or H ends it at once, and the key does its usual work. T does nothing in connected play. A tea table stands beside the plaza road for decoration.

Press **F7** to preview the wind: calm, breeze, gale, then back to the weather. It moves hair, ribbons, fitted cloth, trees, bushes, hanging lanterns and street banners on this client only. Press **F6** to step the traveler through happy, relaxed, surprised, angry, sad and neutral. Yura shows all five. Aster's painted face shows only happy and relaxed. A custom VRM shows the expressions it declares.

Press F8 to cycle Silk character shading on opaque avatar surfaces (custom VRM alpha-cutout and blended layers retain MToon and any authored MToon outlines). The label above the sound label shows the current style. **Hybrid** is the default: semi-PBR skin and fabric, brighter cel-shaded hair and no Silk ink outlines. **Endfield** uses semi-PBR on opaque Silk surfaces except eyes, lashes and small facial details, without Silk outlines. **ZZZ** uses cel shading with Silk ink outlines. Pass `--render-style hybrid`, `endfield` or `zzz` to choose at startup. Ground, water and trees more than 68 m away follow the style too: softer and paler in Endfield, crisper and more vivid in ZZZ. The choice only changes this window. It is never saved or sent to a server.

Press **F9** to turn fine shading off or on: darkening in corners, contact shadows and the glow in the air around lit lamps. It starts on. Pass `--detail low` to start with it off on a slower GPU. Weather, wet paving and lamp light stay the same. The choice only changes this window.

Press **F11** to turn reduced motion on or off, in play or in photo mode. It starts off. On, the camera does not shake, photo roll stays level and `[` `]` do nothing, the photo camera and brightness change without easing, and replies stay in the fixed toast instead of following the speaker. The label beside the style label, the photo strip and the F1 card show the current state. The choice lasts until you close the game.

Within two metres, press E to greet a resident and E again to help. A resident may ask for a commission or pass along plaza news once they trust you. G gives your newest craft. The HUD and the resident's mouth use the same reply. Pass `--locale ja-JP` for romanized Japanese dialogue, valley HUD and customizer labels in solo and connected play. Missing or unsupported locales use `en-US`, as does any single line the chosen locale lacks.

For the traveler, pass `--voice-pcm <file.pcm>` to play one raw mono 16 kHz signed 16-bit little-endian clip (25 ms to 60 seconds, no WAV header). With an audio output device, mouth shapes follow the playback position. Smoke mode mutes playback. No microphone, speech synthesis, upload or voice replication is involved.

For offline lip sync, use an external [Rhubarb Lip Sync](https://github.com/DanielSWolf/rhubarb-lip-sync) executable on PATH, set `RHUBARB_BIN`, or pass `--rhubarb-bin <path>` to the generator. Bare names skip the working directory, even if it appears on PATH. Supply a WAV or Ogg Vorbis recording and a raw PCM copy with the same start and timing. The generator writes only the JSON sidecar into an existing directory. Keep it local because Rhubarb includes the recording path in its metadata.

```sh
python -I -B tools/generate_lipsync_cues.py ../line.wav --out ../line.json
cargo run --locked -p elnath_client -- --voice-pcm ../line.pcm --voice-cues ../line.json
```

Omit `--voice-cues` for live PCM analysis. If a supplied sidecar is unreadable, invalid or differs from the PCM duration by more than 50 ms, the client logs a warning and continues with PCM analysis. Empty tracks also use PCM. A valid track keeps the mouth closed during gaps and hands control back to PCM at the end of its last cue.

The smoke command uses a hidden window and needs a graphics device and a desktop session. It holds F twice and checks both harvests and Foraging level 1. After at least 180 simulation ticks it writes `target/smoke/elnath.png`, decodes it, checks the pixels against the GPU capture and rejects blank scenes. In solo play it frames the player on dry plaza paving for the screenshot and checks the expression weights the rig declares. With `--avatar assets/avatars/traveler-layered.vrm` it also checks all eight of Aster's expression weights and saves a speaking close-up as `portrait.png` in the same directory.

### Customize the traveler

Press **K** to open or close the editor. While the editor is open, **U** cannot consume an item and **Shift** cannot dodge. Use **U / I** to select a row and **J / L** to change it. **J**, **N** and **H** do not reach the practice dummy. Click **FULL**, **BUST**, **FACE** or **BACK**, or press **1-4**, to change the camera view. Press **5** or click **Face 120mm** for a telephoto portrait. Repeat to return to the standard Face lens. While the editor is open, the arrow keys orbit and zoom that view. Closing the editor brings back the gameplay camera. Cycle Preset back to START to restore the launch profile. Palette changes colors alone. Edits last until exit and stay on this client. On Yura only height, skin, hair, iris and catchlight colors and the spring controls have an effect. She has no body morphs, no primary or secondary color and no removable layers. The editor still lists those rows. Aster supports every row. See the [comparison](assets/avatars/README.md#yura). Residents derive their appearance from the world seed, region and home slot.

Load a local file with `cargo run --locked -p elnath_client -- --profile look.json`. For a hidden capture of the editor, add `--smoke` and an output directory. The example version 1 file below uses fields that only Aster shows, so add `--avatar assets/avatars/traveler-layered.vrm` to see all of it.

```json
{
  "version": 1,
  "body": { "height": 1.1, "shoulders": 0.5, "waist": 0.6, "chest": 0.7, "limbs": 0.8 },
  "palette": { "hair": [145, 61, 65], "primary": [77, 93, 197] },
  "layers": { "scarf": false },
  "springs": { "stiffness": 1.3, "drag": 0.8 }
}
```

Omitted fields use the default look. Height clamps to 0.85-1.15, body weights to 0-1 and spring multipliers to 0.25-2. Palette values are three sRGB bytes. Unknown fields and versions fail to load. Use `--overlay` only for a trusted local garment outside Git. See [layer and morph conventions](assets/avatars/README.md#local-vrm-conventions). Profiles never carry file paths or change movement, body collisions or replay.

Use `--qa-suite DIR` from the workspace root with a fresh output directory and a Vulkan desktop session. It hides the window and HUD, runs the two gathers on seed 42 and holds tick 180 for 20 PNGs. It pairs front, three-quarter, back-side, plaza and house facade views with Dawn/Breeze, Midday/Clear, Dusk/Rain and Night/Rain lighting. The presets show drifting motes, rain streaks and dusk lanterns. They leave the world clock unchanged. The camera heights fit both shipped avatars. The suite keeps the player's eyes open on every rig so a blink cannot hide the irises in every shot.

A successful run writes `qa_report.json` last. The report is schema 2. It includes the canonical simulation digest, clock and weather, avatar path, scene counts, `render_style`, `visible_outlines` and relative PNG paths with sampled luminance mean and variance. The lighting presets affect rendering only. Use the digest for replay comparisons. GPU pixels can vary. A previous report, missing requested avatar, blank image or failed readback fails the run. Use `--avatar` only with trusted local files and keep the directory private because it includes the path and pictures. The suite excludes `--smoke`, `--save` and `--connect`.

Use `--qa-holdout DIR` in a separate fresh directory for a hidden Vulkan turntable. It isolates the traveler on black at tick 180 under Midday/Clear. The crown check on Aster reads pixel colors and assumes dark hair and warm skin. On every other rig, Yura included, it poses the mesh and measures how much of the face-painted cranium the hair and headwear cover. It returns to the color check if it cannot find a head. The fixed views run from one profile through the front to the other and leave the back of the head unseen. One more view, at a whole degree from -90° to 90°, is picked by a hash of the avatar file and the region seed. It changes whenever the model does, so nobody can tune for it in advance. Every view is then shot again in flat grey clay, and the pair fails if the traveler's outline, part IDs or depth in 0.1 mm bins differ by one pixel. IDs and depth come from the posed triangles on the CPU, not from a GPU readback, so shader soft tissue, alpha cutouts and unskinned meshes are not compared. With `--avatar`, use only trusted local files and keep the directory private. The report omits the avatar path, but the PNGs show the model.

Every complete run writes `tune` (0°, ±30°, ±60°, ±90°), `holdout` (±45°), `seeded` and `parity` in `qa_report.json`. The first two list PNGs, errors, mirrored comparisons and a verdict. 0° has no mirrored partner. `seeded` records the angle, the avatar SHA-256 it came from and one shot. `parity` has one record per view. The process exits nonzero if any of them fails. The report has `"mode": "qa-holdout"`. The original `--qa-suite` report has no `mode` field. Missing or unreadable frames prevent a complete report. All capture modes refuse existing planned files, including PNGs left by an interrupted run.

Use only tune views for adjustments. Both results are visible together, so repeated inspection can bias validation. The first run exposed width ratios of 70% at ±60° and 71% at ±45° before a trailing ribbon led to the switch to median occupied width. Treat subsequent runs as regression checks. The 75% tune floor allows more variation from angle and accessories across three pairs. The 80% holdout floor asks for closer agreement at the intermediate angle. These are heuristic limits.

#### Check lighting and GPU time

Use `--render-qa DIR` for a hidden 1920×1080 Vulkan run on the bundled traveler or a trusted local `--avatar`. `DIR` must be new or empty, in an existing folder outside any Git checkout, or the run refuses to start. `target/` is inside this one. In PowerShell, use `$env:TEMP\elnath-render-qa`. Add `--render-qa-part timing`, `fit`, `look` or `shade` to run one part.

- `timing` records GPU p50 and p95 at midday, on a rainy night and at a rainy dusk. Each runs with `--detail low`, with the prepass alone, with occlusion and contact shadows, with lamp glow on top as played, with the prepass and occlusion culling, and with everything and occlusion culling. It also records the CPU time and upload size of soft tissue, and every mesh sent to the GPU. Shading may add 3.0 ms and glow 2.0 ms. Use a release build with nothing else on the GPU. The limit is a p95 of 16.6 ms and applies to optimized builds only.
- `fit` looks for pixels lost to the prepass across three blinks and three bodies. The limit is no holes, and at most 1 changed pixel per 1,000 avatar pixels. It also compares the whole plaza in four directions, where at most 20 pixels may change by more than 2 of 255, with and without occlusion culling. For an avatar with `_SOFT_*` masks it also compares soft tissue drawn by the shader with the CPU path.
- `look` takes 37 stills and measures the shown pixels. Under 1% of each play view may clip and under 15% may be near black. The highlight a lamp casts on wet paving must slide at least 0.15 m when the camera moves, and there must be none at midday. The ground at a wall's foot must lose at least 5% more light to occlusion than open ground. The face must be at least 1.5 times as bright as the rainy night behind it. A slow pan may flash at most 0.1% of the paving pixels.
- `shade` walks the avatar from sun into building shade. The body must dim by at least 35%, with no hard line on the face.

The run writes `render_report.json` last and exits nonzero if a limit fails. The report omits the avatar path, but the PNGs show the model.

#### Inspect the client scene

Add `--inspect-json FILE.json` to any capture mode (`--smoke`, `--qa-suite`, `--qa-holdout`, `--motion-qa` or `--render-qa`) to write one bounded report when the capture exits, including after a failed capture. The file must not exist.

```sh
cargo run --locked -p elnath_client -- --qa-suite target/qa --inspect-json target/qa/scene.json --inspect-page 4:50:0 --inspect-events render:warn:0
```

- `--inspect-page DEPTH:SIZE:CURSOR` selects entity nodes. Depth clamps to 32 and size to 1 to 100. The default is `32:100:0`. Pass `nodes.next_cursor` as the cursor in a new run to continue. Null ends pagination.
- `--inspect-events CATEGORY:SEVERITY:CURSOR` filters the last 256 log events, newest first. Categories are `all`, `simulation`, `capture`, `avatar`, `audio`, `render`, `asset` and `app`. Severity is a minimum: `debug`, `info`, `warn` or `error`. The page size also applies to events. `RUST_LOG` still decides what gets logged.
- `--inspect-live PORT` pages a running client instead, with no capture mode. It is off by default and listens on IPv4 loopback only, so any local process can read it while it is on. Port 0 picks a free port and prints it. Connect, send `NEXT` and a line feed for each JSON line, and stop when `next_page` is null. One reader is served at a time. A reader has 30 s to send each command, 10 s to take each response and 120 s in total. Logs are redacted by pattern, so check them before sharing.
- `state_hash` covers the simulation block: region, tick, clock, player, task and replay digests. Equal inputs give the same value on every run. `scene_hash` covers the avatar, cloth, weather and every node, whatever page was requested. Join pages from separate runs only when their `scene_hash` values match. GPU load timing can change it.
- One run writes one page. At 100 nodes per page, the 5,142-node default smoke scene takes 52 runs.
- `presentation.cloth` counts regional skins and their garment solvers. Only a custom `--avatar` with a `.secondary.json` table has them. Both shipped avatars report zero skins, including with `--secondary xpbd`.
- Reports are capped at 256 KiB. They omit component values, UI text and local avatar node names. Log messages lose paths, tokens, email addresses and long hex strings. The leading words of a bare filename with spaces can survive, so read a report before you share it. At `info`, the log includes the GPU, CPU, memory size and OS version.

With a local audio device, run `cargo test --locked -p elnath_client --bin elnath_client mixer_routes_and_mutes_live_sinks -- --ignored` to check the two looping sinks, commission chord, action cues and mute at zero volume.

On a Vulkan runner, use `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` to check the 15 scene images and the isolated views with their clay pairs against independent CPU replays. Each test prints its temporary output path.

### Join a local multiplayer village

Run the server and each player in separate terminals from the workspace root.

```sh
cargo run --locked -p elnath_net --bin elnath_server -- --bind 127.0.0.1:5000 --seed 8 --max-players 8
cargo run --locked -p elnath_client -- --connect 127.0.0.1:5000
```

Run `elnath_server --help` for every option and `--version` for the build and its network protocol.

Players start together. Walk a few steps to see each other. The server steps at 60 Hz and supplies the region seed, nearby poses, pack, skills and task progress. Use the solo controls. The online HUD shows the assigned player number and nearby player count. In connected play, E delivers the resident's reply privately to the player who helped. The standing and memory panels and local event badge are solo only. Other players use the bundled traveler. Custom avatars stay local.

Both commands accept IPv4 loopback only. The development netcode key is public. Without `--token`, each desktop launch signs an open seat claim with the public loopback seat key, takes the first free seat and prints a `--token` for that seat. A seat taken this way is freed 60 seconds after its player disconnects, and the next player without a token can take it with its position and pack. Rejoin with the token before then to keep it. Pass that token after a server restart to return to the same seat. With `--save`, the token restores your saved position, pack and skills whatever order players rejoin in. After a restart, launches without a token take only seats nobody has claimed with a `--token`. A full or unavailable server, or one that refuses the token, times out after ten seconds. The server logs seat refusals. Failed netcode handshakes never reach seat admission. The desktop predicts only its own movement and blends corrections up to 1 m. Other players and residents render about three ticks behind the server. Use matching protocol 15 client and server builds and reissue older seat tokens. Every 300 simulation ticks the server logs connected seats, step and publish duration in microseconds (p50, p95 and maximum over 60 ticks) and encrypted link bytes per second in each direction, excluding IP and UDP headers.

To issue seats from a private key, write 64 hex digits to a file outside the checkout and pass it to the server. Tokens last 24 hours unless `--ttl-secs` says otherwise. Both key file flags reject the public loopback fixture. A server using private keys refuses development tokens.

```sh
cargo run --locked -p elnath_net --bin elnath_server -- --issue 0 --client-id 1001 --seat-key-file ../seat.key
cargo run --locked -p elnath_net --bin elnath_server -- --seat-key-file ../seat.key --save ../zone.save
cargo run --locked -p elnath_client -- --connect 127.0.0.1:5000 --token <hex>
```

During rotation, serve with `--seat-key-file ../new.key --previous-seat-key-file ../seat.key` to accept tokens from both keys. Issue replacements with the new key. Omit the previous file on the next start to retire it. To reject tokens for one client issued before a cutoff, add `--revoke-client 1001:<unix-seconds>`. This cutoff rejects tokens with `issued_at < cutoff`. To reject one exact token, add `--revoke-token <hex>`.

`--issue` writes only the hex token to stdout. It prints `issued_at=<seconds> expires_at=<seconds>` to stderr in Unix seconds. Issue the replacement first and use its `issued_at` as the client cutoff. A token issued in the same second remains eligible.

The server accepts an issuer clock up to 60 seconds ahead (`ISSUE_SKEW_SECS`). To exclude every token already within that window, use the server's current Unix time plus 61 seconds as the cutoff and issue the replacement at or after that cutoff. Earlier replacements will also be refused.

On reconnect, an open token requests the seat the client held in this server process. If the server API has set a cutoff for that seat and the token predates it, the server refuses the token even when another seat is free.

Key settings apply to new connections. A revocation also closes a connection whose token it covers. Key files must be supplied again after a restart, and so must revocations unless they are in a file. To keep them, serve with `--revocations <path>`. Any `--revoke-*` flag alongside it is written to that file before the server accepts a connection. To revoke while the server runs, use a second shell:

```sh
elnath_server --revoke-only --revocations ../revoked.txt --seat-key-file ../seat.key --revoke-token <hex>
elnath_server --revoke-only --revocations ../revoked.txt --revoke-client 1001:<unix-seconds>
elnath_server --seat-key-file ../seat.key --save ../zone.save --revocations ../revoked.txt
```

The first `--revoke-*` flag creates the file. Without one, a missing file stops startup, so a mistyped path cannot admit revoked tokens. A running server checks the file about once a second and adds new entries. A connected player whose token is now revoked is disconnected on the next server step and cannot act any more. Their seat, position and pack stay reserved for a replacement token. Their client notices after about three seconds without an answer, and the same client id cannot reconnect before then. Deleting a line takes effect at the next start. If the file becomes unreadable, the server logs that and keeps its current policy.

`--revoke-token` checks the token against `--seat-key-file` (and `--previous-seat-key-file` if given) and refuses one that neither key signed. The command line, with the token in it, may be visible to other local users and kept in shell history.

The file is UTF-8 text, at most 4,096 entries, starting with the line `elnath-revocations v1`. Each further line is `token <digest> <expiry>`, `client <id> <cutoff>` or `seat <index> <cutoff>`, with no comments or blank lines. Tokens are stored as BLAKE3 digests that cannot be used to connect. A sibling `.lock` file serializes writers and can stay in place.

Tokens are bearer credentials. Keep the server on loopback.

The seat-only commands above use the public development netcode key. To require a private handshake, prepare two independent random keys (64 hex digits each) outside the checkout. Keep both files with the server and issuer. Omitted key flags select public fixtures. The netcode file rejects the all-zero key.

Start the server, then run the issuer and client in a second shell. Save the token file as ASCII or UTF-8 without a BOM. In Windows PowerShell 5.1, `>` writes UTF-16, so replace `> ../join.hex` with `| Out-File -Encoding ascii ../join.hex`.

```sh
elnath_server --bind 127.0.0.1:5000 --netcode-key-file ../net.key --seat-key-file ../seat.key
elnath_server --issue-connect --addr 127.0.0.1:5000 --client-id 1001 --seat 0 --ttl 600 --connect-ttl 30 --netcode-key-file ../net.key --seat-key-file ../seat.key > ../join.hex
elnath_client --connect-token-file ../join.hex
```

Give the client only the resulting bearer token. Keep it private. Omit `--seat` for an open seat. Standard error reports the seat's Unix issue and expiry times (`--ttl` defaults to 86400 seconds) and whether each key is `private` or `public-loopback`. Join before both the seat and the handshake token expire (`--connect-ttl` accepts 1 to 300 seconds, default 30). Reissue for a later join. The same `--revocations` file applies to these tokens. Use a `--revoke-client` cutoff for them, because `--revoke-token` takes the hex printed by `--issue`.

To issue tokens over HTTP, run the login service as a separate process. Give the calling backend its own random 64-hex-digit key:

```sh
elnath_server --serve-login 127.0.0.1:8080 --addr 127.0.0.1:5000 --caller-key-file ../caller.key --netcode-key-file ../net.key --seat-key-file ../seat.key
```

`POST /v1/connect-token` with `Authorization: Bearer <caller key>`, `Content-Type: application/json` and a body such as `{"client_id":1001,"seat":0}` returns `connect_token`, the same hex that `--issue-connect` prints, and its `expires_at`. Leave `seat` out for an open seat. The seat claim lasts as long as the connect token (`--connect-ttl`). Each client id gets at most 5 tokens a minute.

The service speaks plain HTTP on loopback only and has no TLS. It has no accounts either: whoever holds the caller key can request a token for any client id. Only a backend that has already signed the player in should call it.

To record the bridge repair in a local PostgreSQL world, set `ELNATH_DATABASE_URL` in the environment and add `--pg-schema <name>`. The server applies outstanding migrations, or exits if it cannot. It holds the repair only, so keep using `--save` for the zone. Clients can see a repair shortly before it is recorded. The server submits it again after a connection failure or restart. The flag has not been tried against a real PostgreSQL server.

For a hidden capture, add `--smoke target/online` to the player command. It gathers once, waits for the server inventory and visible player VRMs, then verifies `target/online/elnath.png`.

| Package | Responsibilities and exact direct pins |
|---|---|
| `elnath_core` | IDs, intents, receipts, NPC records, region schema and hashing. BLAKE3 1.8.9, Serde 1.0.230 and serde_json 1.0.157 |
| `elnath_sim` | Headless CLI, fixed ticks and journal. bevy_app and bevy_ecs 0.20.1, bevy_rapier3d 0.37.0 with only `dim3` and `enhanced-determinism` (Rapier 0.36.1), shared Serde and serde_json |
| `elnath_worldgen` | noise 0.9.0 for elevation, symbios-ground 0.4.2 for thermal erosion and biome weights, ghx_proc_gen 0.10.0 for lot adjacency, symbios-shape 0.5.0 for building volumes, shared serde_json |
| `elnath_net` | Headless `elnath_server`, offline `elnath_cli` and shared zone client library. lightyear 0.31.0 with Elnath movement prediction and interpolation, bevy_replicon 0.45.11, bevy_app, bevy_ecs and bevy_state 0.20.1, BLAKE3 1.8.9 for seat token MACs, httparse 1.10.1 for the login service |
| `elnath_client` | Bevy 0.20.1 with native ButtonInput, bevy_vrm1 0.11.1, image 0.25.10 for PNG verification, shared Serde and serde_json for the QA report and bevy_symbios_ground 0.8.0 with the optional Avian `physics` feature off |

## License and asset audit

Run these checks from a Git checkout with Python 3.11 or newer. The audit uses the local Cargo cache. On a fresh runner, populate it once with `cargo fetch --locked` before going offline.

```sh
python -I -B tools/audit_provenance.py
python -I -B -m unittest discover -s tools -p test_provenance_audit.py
```

The CLI prints one JSON report and exits 0 on success or 1 for audit, schema or file errors. Use `--metadata-json PATH` to substitute saved Cargo metadata. The asset check always reads this checkout. CI runs both checks. See [the license policy](docs/SYSTEMS.md#license-and-asset-provenance) for the allowlists and the disabled Lightyear dependency.

Stage new assets so Git lists them. Add a repository-relative key to [the manifest](assets/PROVENANCE.json) for every tracked file under `assets/` except the manifest itself, and for tracked media anywhere. Record `sha256` (lowercase hex), `license` (MIT, Apache-2.0 or CC0-1.0), `origin`, `author` and the tracked `generator` script for procedural files. Use forward slashes. Hash file bytes with LF endings for Markdown and Fluent text. Review authorship, upstream terms and distribution notices separately.

## Offline content and resident checks

Run `cargo test --locked -p elnath_core content::` to validate the v1 catalog, `cargo test --locked -p elnath_sim --lib content_ir` to validate the content pack and `cargo test --locked -p elnath_sim --test npc_replay` to replay a seeded settlement. All run on CPU.

`builtin_content_ir()` exports the built-in material, recipe, routine and daily order definitions in memory. Deserialize JSON into `ContentIr` and call `validate_content_ir` before using it. The graph check assumes repeatable gathering and crafting. A particular settlement may lack a workshop. `ContentPack::built_in()` wraps this catalog with one fallback goal and greeting ID per personality. Call `validate()` on a decoded pack.

For an active region, pass `NpcDecisionSource::Record` to `Simulation::step_with_decisions` with a fresh `NpcDecisionLog`. Serialize it as JSON. Start with the same bundle, actor state and inputs, load `NpcReplay::from_json` and pass `NpcDecisionSource::Recorded` each tick. Check `report().fallbacks()` and the final `Simulation::digest()`. Missing or rejected choices use authored behavior. These library checks do not load assets or call a model.

## Saves and checks

Every turn appends to `valley.save` by default. Run the same command again to resume as A. Type `switch` for B. Each file holds one expedition and up to 2,048 commands. Use a new filename for a fresh world.

The local journal replays the ordered commands and checks a BLAKE3 digest of each command, result and valley state. It rejects incomplete records and incompatible content. Keep a backup of saves you care about. It cannot detect removal of a complete suffix or protect against deliberate editing.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cargo check --locked -p elnath_client
python -I -B tools/generate_architecture_map.py --check
python -I -B tools/test_architecture_map.py
```

[GitHub Actions](docs/SYSTEMS.md#gates) runs `fast-checks` (architecture map, privacy, offline `audit_provenance.audit_assets`, credential and forbidden-filename scanning, workspace-crate and `.osv-scanner.toml` schema/expiry checks, `audit_save_compat.py --check-repo`, `audit_locales.py`, `audit_shaders.py --strict`, `economy_audit.py`, the MIT and permission check on every bundled `.vrm`, and advisory `lint_hotpaths.py`), standard-library Python tool tests on Ubuntu (`ubuntu-24.04`) and Windows (`windows-2025`), `rustfmt` and full Cargo provenance checks, Clippy and tests on the four headless crates, and OSV scans of `Cargo.lock`. CodeQL scans all workspace crates (`crates/*`, including `crates/elnath_client`), Python tools and GitHub Actions on all `pull_request` branches, pushes to `main`, `workflow_dispatch:` and weekly schedules. OpenSSF Scorecard runs on pushes to `main`, branch protection changes, `workflow_dispatch:` and a weekly schedule.

The default workspace members are CPU-only. The desktop preview is a separate target. The expedition still uses the fixed valley and authored dialogue. Generated regions are independent of that save. Loopback multiplayer is playable via `elnath_server` and `elnath_client --connect`; model-driven conversations and database recovery remain future work.

### Headless economy audit

```sh
cargo test --locked -p elnath_sim --lib economy_horizons -- --nocapture
cargo test --locked -p elnath_sim --test economy_stress
cargo test --locked -p elnath_sim --test economy_stress -- --ignored --nocapture
python -I -B tools/economy_audit.py
python -I -B -m unittest discover -s tools -p test_economy_audit.py
```

Two makers gather, craft, use boosts and compete for a potter's order. The Rust test checks each pack, compares the 30-day replay digest and verifies the [ledger](tools/economy_ledger.json) at days 30, 90 and 365. It prints the three digests and cumulative counts. `economy_stress` adds barter, stall purchases and border crossings on three seeds. Its [365-day results](docs/SYSTEMS.md#m3-trade-between-regions) come from the ignored test.

The Python command reads that ledger by default. Pass a JSON file as its only argument to check another run in the same format. Start with empty packs. Count each commission delivery once, excluding it from ordinary gifts. Count consumed doses in items, not charges.

The report divides gathered and crafted items by all items spent, then divides the surplus by elapsed days. A period with no activity has a null ratio. The command exits nonzero for invalid counts, conservation failures or cumulative production above 115% of consumption at any horizon. This threshold allows the fixture's initial reed stock. It measures item accumulation only. Markets, gold sinks and interactive notebooks remain open.

### Headless Atlas checks

```sh
cargo test --locked -p elnath_sim --test worldgen_invariants -- --nocapture
```

The suite generates 72 regions twice and checks access to workshops, gathering plots and raw materials. On seeds 7 and 99 it also walks one player through nine regions. The fresh save must fit in 384 bytes with zero region deltas. The explored save must fit in 48 KiB with one active and eight dormant regions. The test prints elapsed time for the world digest, save and restore. Timings are diagnostic and include no disk I/O.

```sh
cargo test --locked -p elnath_sim --test seed_sweep
cargo test --locked --release -p elnath_sim --test seed_sweep -- --ignored --exact sixty_four_seeds_survive_two_days
```

The first command checks terrain, dry spawn, navigation, a short simulation and checkpoint recovery for 64 home regions, and that each spawn can walk into a neighbouring region. It also checks material access in one flooded home and its eight neighbours. The second runs two simulated days on each home.

Run the wider material check separately. It currently fails in [13 of 576 regions](docs/evidence/2026-12-26-sim-149d-576-region-world-sweep.md) because the spawn's walkable component lacks an interior ore sample. The check excludes border samples and does not attempt gathering.

```sh
cargo test --locked --release -p elnath_sim --test seed_sweep -- --ignored --exact sixty_four_seeds_cover_nine_regions_each
```

Check the ways out of all 576 regions:

```sh
cargo test --locked --release -p elnath_sim --test seed_sweep -- --ignored --exact sixty_four_seeds_open_a_seam_from_nine_regions_each
```

## Design

- [Play through the expedition on paper](CORE_LOOP.md)
- [Review the proposed rules and failure cases](MECHANICS_LOCK.md)
- [Read the architecture and milestones](SPEC.md)
- [Browse the open-source research](OSS_LANDSCAPE.md)

[MIT license](LICENSE)
