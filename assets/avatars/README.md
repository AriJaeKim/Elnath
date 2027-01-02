# Yura, Aster and Breeze

Original SFW avatars for Elnath. Copyright 2026 Ariel.
The [MIT license](../../LICENSE) covers the source, avatars and animation, including use, modification and redistribution with the license notice.

`yura.vrm` is the player's default avatar. Residents and other online players wear `traveler-layered.vrm` (Aster). Aster also replaces Yura when her file is missing. The [Yura section](#yura) covers her source, license metadata and customizer support.

## Aster

The metadata of the two traveler VRMs, revisions 1.4 and 1.5, links the standard VRM license page, identifies MIT as the additional license, and sets all eight VRM 1.0 permission and SFW safety flags explicitly.

[Generator](../../tools/generate_traveler.py) authored for this project with AI assistance. Rebuild from the workspace root with `python -I -B tools/generate_traveler.py`. Rebuild the [paint sheets](../textures/README.md) first when changing textures. The meshes, palette, skeleton and motion keys are original. No external models, textures, motion capture or downloads are used.

| File | Content | SHA-256 |
|---|---|---|
| yura.vrm | Default player rig. VRM 1.0 skinned humanoid in fixed clothing, with expression morphs, 23 springs and 20 colliders | `0d3faa5c92b9d94343b98925779ac026b4d4bb2f9c892f5c4c76ccada086c7ea` |
| traveler.vrm | VRM 1.0 skinned humanoid, MToon materials, gaze bones, spring ribbon and ponytail | `695a877c3271ad5b484b8b87bb6755a8e72fe4f18b1cd8abd41c26e718f5d3f1` |
| traveler-layered.vrm | Resident, online player and fallback rig with removable jacket, scarf and headgear, using the same painted sheets | `28cac25e6476004c9d2778b0a97754f1206ca22a8823a998f2321a6fdda192d0` |
| traveler.vrma | VRMA 1.0 looping idle pose | `bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af` |

Aster wears a split courier jacket, high-tops, a utility belt and the original scarf colors. The generator rounds the face and hair profiles by subdivision. The eyes share the portrait scale with the head. The WESL shader assumes translation-only inverse binds and a forward axis of +Z. Each vertex follows one joint, except in the sleeves from 50 mm before the elbow to 50 mm past it. There the weight moves smoothly from the upper arm to the lower arm, with one shared value for every layer at the same distance along the arm. The back ribbon and ponytail have separate springs. The jacket follows the skeleton. The desktop client adds chest expansion and landing compression and feeds movement into the two spring chains. These effects live outside the clip. The client animates blinking in the vertex shader. Other viewers get the idle clip and gaze bones without expression morphs.

Both traveler rigs have 53 joints and 75,776 triangles. The layered rig uses 26 materials instead of 15. Both use the same 3.2-second idle clip with 15 rotation channels and matching first and last keys.

Use `--avatar assets/avatars/traveler-layered.vrm` to play as Aster. Use the local override in the [preview instructions](../../README.md#generate-and-preview-a-region) for other models. Keep these public fixtures unchanged when testing private files.

## Yura

Ariel's original dressed avatar, revision 15.4h. The body derives from the Blender Studio Human Base Meshes bundle, which is CC0. The clothing, hair and textures are original Elnath work. She has no generator in this repository, so the file cannot be rebuilt from source here. After export, 46 zero-length normals on the boot soles were replaced in place with the normals of their adjacent faces. A new export needs the same fix.

The file is 43,570,396 bytes, with 146 skin joints, 41 materials, 26 embedded images and 867,696 triangles. Aster has 75,776 triangles. The springs move the hair (6 chains), the apron and the lower edge of the suit and harness (13, named `Skirt_0` to `Skirt_12`), the neck ribbon (2) and the head ribbon (2). She has no clip of her own and plays `traveler.vrma`.

The embedded VRM 1.0 metadata names Ariel as author, links the standard VRM license page (`https://vrm.dev/licenses/1.0/`) and `https://spdx.org/licenses/MIT.html`, and explicitly sets all MIT/SFW permission fields via `tools/patch_vrm_metadata.py --apply-mit` while preserving the BIN chunk byte-for-byte.

Customizer support differs by rig:

| Control (**K** or `--profile`) | Yura | Aster (`traveler-layered.vrm`) |
|---|---|---|
| Height | Yes | Yes |
| Shoulders, hips, waist, chest, limbs, softness | No. She has no body morphs | Yes, in the shader |
| Skin, hair, iris and catchlight colors | Yes. The color tints her textures | Yes |
| Primary and secondary colors | No. No material has these names | Yes |
| Jacket, scarf and headgear | No. Her clothes are one fixed outfit | Yes |
| Spring stiffness and drag | Yes, all 23 chains | Yes, 2 chains |

The editor still lists the rows that have no effect on Yura. A profile keeps those values, and they apply again when it is loaded with Aster. Yura shows all five F6 expressions and five vowel shapes. The chest breathing and landing compression in the client cover Aster only.

## Local regional sidecars

Run `python -I -B tools/export_secondary.py FILE.vrm` on an authorized local file outside Git. The command writes or replaces the sibling `.secondary.json` and `.secondary.bin`. Use `--avatar FILE.vrm --secondary xpbd` to load them. Stock ignores both. The exporter flag `--cloth` adds a procedural skirt and three open panels on top of the imported wardrobe. The original clothing remains in place and can intersect them. Studio controls the added skirt, sleeve and jacket together through outerwear and the added scarf separately. Keep local inputs, tables and QA output outside the repository.

V1 takes one or more indexed triangle primitives from marked meshes on the same skin, in metres, Y up, +Z forward, translation-only bind nodes and packed float32 positions and uint32 indices. Export the final triangulated mesh and all UV splits together. Put a `softTissueMasks` object in the mesh extras mapping `breast.L/R`, `glute.L/R`, `thigh_inner.L/R`, `thigh_outer.L/R` and `belly` to nine float32 scalar attribute names. Expand each L/R pair into two keys. Duplicate positions must agree on normalized weights, including across primitives. The first primitive with weight in all nine regions shapes the cages. The others are listed in `extra_parts` with the same hashes and indices, and their vertex rows follow in that order in the same table. A mesh that covers fewer regions still needs all nine attributes, filled with zeros.

The manifest binds the avatar, position, index and table SHA-256 values to the skin, node, primitive and material. Each little-endian vertex row stores the first coincident source index in its own primitive and entry count as two uint32 values. Entries store a uint32 region index followed by float32 weight and two bilinear coordinates on the four free surface samples. Right-side samples and their bilinear coordinates are mirrored. Regenerate both files together after changing the exporter. Weights that round to zero in float32 are omitted. Avoid crossing left and right masks. In overlaps the larger side weight wins, and ties suppress both sides. Each region needs at least one surviving indexed vertex. Deep samples are fixed. V1 reserves empty contact and corrective lists. Limits are 250,000 vertices across all primitives, 128 KiB of JSON, a 32 MiB table and a 256 MiB VRM. The reader accepts no sidecar file references.

The generator separates the jacket body, scarf and head ornaments by material prefix. The fitted base, sleeves, boots and belt stay on. The outline is a child of its painted primitive and follows layer visibility.

### Hand poses

Each glove adds five optional three-joint chains under the hand. The thumb uses metacarpal, proximal and distal roles. Each other finger uses proximal, intermediate and distal roles. The original 23 joint indices and idle VRMA are unchanged. Run `python -B tools/test_textures.py` to check the exported chains, weights and inverse binds and compare all three rebuilt files against the hashes above.

The [client layer](../../crates/elnath_client/src/hand_pose.rs) adapts the digit order and contact frames of Pinch, CarryBar and OfferRing from [Kevin Ngo’s Handcraft catalog](https://github.com/kevintngo/handcraft/blob/af2c578e6489afe88bf5dcc092a5da5cac11be68/library/catalog.json) at `af2c578e6489afe88bf5dcc092a5da5cac11be68` ([MIT notice](../../NOTICE)). Elnath authors the angles and retimes them for pickup, a short hold and social gestures. The VRMs contain no Handcraft meshes or clips. External rigs can omit any finger roles. Available wrist tracks still play.

### Local VRM conventions

Silk shades opaque skinned MToon parts on `--avatar`. Silk and the palette split material names on dots, underscores, hyphens, spaces and slashes. They ignore case, empty words and numbers such as Blender's `.001`. The last recognized word wins, so `Mat_Iris_L` uses `iris`. Three rules take priority, in order.

- The `teeth` token always selects mouth detail, as in `CS.Teeth.ivory`.
- `tights` or `hosiery` anywhere in a word selects hosiery, including `SheerTights` and `BlackHosiery_01`.
- The `sole` token selects scuffed leather unless paired with `gold` or `jewel`. Aster's `sole` and `jacket.sole` also keep their jewel paint.

A material named only `Lower` or `Crease` (an optional `CS` prefix and side suffix allowed) takes its role from the mesh, primitive and owning node names, which also split on camelCase (`CS_LowerLash_L`). Lash or brow words give a lash line, `Waterline` or `LidCrease` a painted line, and `Eyelid` face skin that follows the Studio skin colors. On a plain eye, head or face owner, `Lower` is a lash line and `Crease` a painted line. Garment and trim words give cloth. If the names say nothing or name both an eye and a garment (`Head_Bow`), the part stays cloth, logs a warning and is tagged `AmbiguousPaint`; rename the material or mesh to settle it.

An unset (white or black) MToon shade falls back to violet, except on face and skin. Those get a warm tone as bright as that violet, with the hue taken from the rig's authored skin or face shade when it has one.

Use `face` or `porcelain` for the face, `skin`, `bodyskin` or `concha` for skin, and `hair` or `lilac` for hair. Eyes (`iris`, `tide`, `steel`, `ivory`, `sclera`) use a top-to-bottom eye sheet with the upper lid at v=0. Without an iris map, Silk samples the original UVs and adds a moving reflection to the iris. Use `Carbon`, `cloth`, `fabric` or garment names such as `shirt`, `shorts` and `jacket.primary` for the cloth ramp. Unknown names use generic cel shading.

Motion QA counts `hair` and numbered locks such as `CS.lock3.hair` as scalp cover. Headgear such as `M_Headgear Gold` also counts. Clothing such as `coat.hair` does not.

For iris depth and moving highlights, give `iris`, `tide` or `steel` an MToon `shadingShiftTexture` on UV0. Use a full 0-1 sheet per eye, with the pupil near the center. Mirrored U is fine. Pack linear data into a PNG (HDMF). Red paints the internal light, green controls depth (white is flat, black is deepest) and blue paints the surface ring. Keep the outer 10% of the iris radius white in green to anchor the outline. Set the shift scale to zero if other MToon viewers should ignore the map. Any shift map on these materials opts into this convention.

For a face shadow map, set the face material's MToon `shadingShiftTexture` on UV0. Paint paired distance fields in red (light from head-local -X) and green (+X). Brighter values catch light earlier. Pack linear data, as for the iris: Silk reads the stored bytes without sRGB decoding, and the split sits near 0.47 (byte 120). The avatars in this folder (`yura.vrm`, `traveler-layered.vrm` and `traveler.vrm`) are exceptions. Their generators encode the face map as sRGB, so convert that map to linear if you load a copy from another path. Place the nose, brow and jaw transitions in the map using your face UVs. Omit the texture for a smooth head-local ramp with sculpted relief.

Enable MToon world-coordinate outlines with a positive width to opt into Silk's distance-scaled hull. With vertex colors, width scales linearly to the maximum stroke at 0.55 mm. `COLOR_0.a` then scales that stroke per vertex from zero to full width. Without vertex colors, 0.45 mm gives half the maximum stroke. Use lower alpha on fingertips, toes or the jaw. Eyes, `catchlight`, `lip`, `rose`, `ice`, `lash`, `brow`, `ink`, `gold` and `jade` always skip the hull. Cutouts and transparent materials keep MToon.

Layer controls use the first recognized layer word, even after an exporter prefix. Use `jacket`, `scarf` or `headgear`, for example `M_Jacket_Primary`. The aliases `outerwear` and `accessories` map to jacket and scarf. Body materials without a layer word remain visible. The client recognizes `skin`, `face`, `hair`, `highlight`, `iris`, `catchlight`, `primary` and `secondary`. Local MToon materials keep their authored colors at the default palette. A changed channel sets the per-instance color and shade while preserving alpha and textures.

Name optional glTF morph targets `shoulders`, `hips`, `waist`, `chest`, `limbs` or `softness`. The editor leaves expression targets alone. Aster uses the same weights in its bind-space shader. Spring multipliers act on the rig's existing VRM spring joints. Aster has ribbon and ponytail chains only.

For a local additive layer, pass `--overlay` a trusted, self-contained, garment-only VRM 1.0 outside Git. It renders on the player with the same profile and motion clip, using its own skeleton. Match bind pose, morph names and dimensions to the base. There is no automatic retargeting of garment geometry, cloth collision or phase lock between asynchronously loaded clips.
