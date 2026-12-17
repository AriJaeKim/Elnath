# Aster and Breeze

Original SFW fixtures for Elnath, revisions 1.2 and 1.3. Copyright 2026 Ariel.
The [MIT license](../../LICENSE) covers the source, avatar and animation, including use, modification and redistribution with the license notice.
The VRM metadata links the standard VRM license page and identifies MIT as the additional license.

[Generator](../../tools/generate_traveler.py) authored for this project with AI assistance. Rebuild from the workspace root with `python -I -B tools/generate_traveler.py`. Rebuild the [paint sheets](../textures/README.md) first when changing textures. The meshes, palette, skeleton and motion keys are original. No external models, textures, motion capture or downloads are used.

| File | Content | SHA-256 |
|---|---|---|
| traveler.vrm | VRM 1.0 skinned humanoid, MToon materials, gaze bones, spring ribbon and ponytail | `2c875da54a1049264637fa5ca0b3200d861251fb61eb92c642e9e9fb9cb219bb` |
| traveler-layered.vrm | Default desktop rig with removable jacket, scarf and headgear, using the same painted sheets | `15d96a6c1722f0a3a3a4afc20761c1cb1253ec1477cf069e30770a8ee7784699` |
| traveler.vrma | VRMA 1.0 looping idle pose | `bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af` |

Aster wears a split courier jacket, high-tops, a utility belt and the original scarf colors. The generator rounds the face and hair profiles by subdivision. The eyes share the portrait scale with the head. The WESL shader assumes one rigid joint per vertex, translation-only inverse binds and a forward axis of +Z. The back ribbon and ponytail have separate springs. The jacket follows the skeleton. The desktop client adds chest expansion and landing compression and feeds movement into the two spring chains. These effects live outside the clip. The client animates blinking in the vertex shader. Other viewers get the idle clip and gaze bones without expression morphs.

Both rigs have 23 joints and 59,072 triangles. The layered rig uses 26 materials instead of 15. Both use the same 3.2-second idle clip with 15 rotation channels and matching first and last keys.

Use the local override in the [preview instructions](../../README.md#generate-and-preview-a-region) for other models. Keep these public fixtures unchanged when testing private files.

The generator separates the jacket body, scarf and head ornaments by material prefix. The fitted base, sleeves, boots and belt stay on. The outline is a child of its painted primitive and follows layer visibility.

### Local VRM conventions

Use lowercase material names. Prefix an optional primitive with `jacket.`, `scarf.` or `headgear.`, for example `jacket.primary`. The aliases `outerwear` and `accessories` map to jacket and scarf. Unprefixed body materials remain visible. The client recognizes `skin`, `face`, `hair`, `highlight`, `iris`, `catchlight`, `primary` and `secondary`. Local MToon materials keep their authored colors at the default palette. A changed channel sets the per-instance color and shade while preserving alpha and textures.

Name optional glTF morph targets `shoulders`, `hips`, `waist`, `chest`, `limbs` or `softness`. The editor leaves expression targets alone. Aster uses the same weights in its bind-space shader. Spring multipliers act on the rig's existing VRM spring joints. Aster has ribbon and ponytail chains only.

For a local additive layer, pass `--overlay` a trusted, self-contained, garment-only VRM 1.0 outside Git. It renders on the player with the same profile and motion clip, using its own skeleton. Match bind pose, morph names and dimensions to the base. There is no automatic retargeting of garment geometry, cloth collision or phase lock between asynchronously loaded clips.
