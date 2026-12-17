# Aster and Breeze

Original SFW fixtures for Elnath, revision 1.2. Copyright 2026 Ariel.
The [MIT license](../../LICENSE) covers the source, avatar and animation, including use, modification and redistribution with the license notice.
The VRM metadata links the standard VRM license page and identifies MIT as the additional license.

[Generator](../../tools/generate_traveler.py) authored for this project with AI assistance. Rebuild from the workspace root with `python -I -B tools/generate_traveler.py`. Rebuild the [paint sheets](../textures/README.md) first when changing textures. The meshes, palette, skeleton and motion keys are original. No external models, textures, motion capture or downloads are used.

| File | Content | SHA-256 |
|---|---|---|
| traveler.vrm | VRM 1.0 skinned humanoid, MToon materials, gaze bones, spring ribbon and ponytail | `2c875da54a1049264637fa5ca0b3200d861251fb61eb92c642e9e9fb9cb219bb` |
| traveler.vrma | VRMA 1.0 looping idle pose | `bc9691792df2e71f5259c39d9bab76460a5b332bc13126f137bf0ae81e4c54af` |

Aster wears a split courier jacket, high-tops, a utility belt and the original scarf colors. The generator rounds the face and hair profiles by subdivision. The eyes share the portrait scale with the head. The WESL shader assumes one rigid joint per vertex, translation-only inverse binds and a forward axis of +Z. The back ribbon and ponytail have separate springs. The jacket follows the skeleton. The desktop client adds chest expansion and landing compression and feeds movement into the two spring chains. These effects live outside the clip. The client animates blinking in the vertex shader. Other viewers get the idle clip and gaze bones without expression morphs.

The fixture has 23 joints, 15 materials and 59,072 triangles. The 3.2-second idle clip samples 15 rotation channels, with matching first and last keys.

Use the local override in the [preview instructions](../../README.md#generate-and-preview-a-region) for other models. Keep these public fixtures unchanged when testing private files.
