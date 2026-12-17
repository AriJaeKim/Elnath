# Elnath paint sheets

Original artwork and generators, copyright 2026 Ariel. The [MIT license](../../LICENSE) covers all PNGs and their source. No third-party art, fonts, models or online services are needed to regenerate them.

From the workspace root with Python 3 and Pillow 12.2.0 available, run

```sh
python -B tools/generate_textures.py
python -B tools/generate_hud.py
python -I -B tools/generate_traveler.py
python -B tools/test_textures.py
```

The client embeds meadow, stone, plaster, timber, roof and leaf albedo as sRGB. Leaf alpha cuts out the crossed tree cards. Water stores linear X and Z normal components in red and green, and foam in blue. The region, clock, resident and controls plates sit behind live Bevy text.

The traveler generator packs face, iris, coat, cloth and hair albedo, a two-channel signed-distance field (`shift`) and a matcap (`gloss`) into the VRM. Red and green encode the negative and positive X light sweeps in head space. The PNG stores sRGB values for linear sampling. The different brow thresholds follow the asymmetric fringe.

The hair and lilac materials carry the strand highlight mask (`ring`) in the shading shift slot. Its MToon scale is zero. Silk reads red directly to break the moving specular band across the painted locks. The plain woven cloth covers the scarf and trim. The jacket adds chevrons and double seams.

The bundled model uses `silk.wesl` for face light, shifted strand highlights, iris parallax, corneal reflections and a distance-scaled hull. The file retains MToon parameters and the matcap for other viewers. Local overrides use the importer's MToon pass.
