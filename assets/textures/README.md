# Elnath paint sheets

Original artwork and generators, copyright 2026 Ariel. The [MIT license](../../LICENSE) covers all PNGs and their source. No third-party art, fonts, models or online services are needed to regenerate them.

From the workspace root with Python 3 and Pillow 12.2.0 available, run

```sh
python -B tools/generate_textures.py
python -B tools/generate_hud.py
python -I -B tools/generate_traveler.py
```

The client embeds meadow, stone, plaster, timber, roof and leaf albedo as sRGB. Leaf alpha cuts out the crossed tree cards. Water stores linear X and Z normal components in red and green, and foam in blue. The region, clock, resident and controls plates sit behind live Bevy text.

The traveler generator packs face, iris, coat and hair albedo, the cheek and nose signed-distance field (`shift`) and a view-space highlight (`gloss`) into the VRM. MToon adds the distance field to the light response to move the cel boundary. This is a single symmetric mask. The hair highlight follows view-space normals. Silhouette width is in world units.
