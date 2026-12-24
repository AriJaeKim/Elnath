# Elnath paint sheets

Original artwork and generators, copyright 2026 Ariel. The [MIT license](../../LICENSE) covers all PNGs and their source. No third-party art, fonts, models or online services are needed to regenerate them.

From the workspace root with Python 3 and Pillow 12.2.0 available, run

```sh
python -B tools/generate_textures.py
python -B tools/generate_hud.py
python -I -B tools/generate_traveler.py
python -B tools/test_textures.py
```

The client embeds meadow, plaster, timber and leaf albedo as sRGB. `stone.png` and `roof.png` are kept but no longer loaded. The Victorian sheets below replaced them. Leaf alpha cuts out the crossed tree cards. Water stores linear X and Z normal components in red and green, and foam in blue. The region, clock, resident and controls plates sit behind live Bevy text.

The traveler generator packs face, iris, coat, cloth and hair albedo, a two-channel signed-distance field (`shift`) and a matcap (`gloss`) into the VRM. Red and green encode the negative and positive X light sweeps in head space. The PNG stores sRGB values for linear sampling. The different brow thresholds follow the asymmetric fringe.

The hair and lilac materials carry the strand highlight mask (`ring`) in the shading shift slot. Its MToon scale is zero. Silk reads red directly to break the moving specular band across the painted locks. The plain woven cloth covers the scarf and trim. The jacket adds chevrons and double seams.

The bundled model uses `silk.wesl` for face light, shifted strand highlights, iris parallax, corneal reflections and a distance-scaled hull. The file retains MToon parameters and the matcap for other viewers. Local overrides use the importer's MToon pass.

## Victorian PBR sheets

`victorian/` holds five tileable 512 by 512 materials. `masonry.rs` embeds them and draws paving, walls, trim, roofs and timber with `ExtendedMaterial<StandardMaterial, Weathered>`. It divides out each sheet's mean albedo, so mesh colours set the brightness.

| Material | Pattern | Suggested tile size |
|---|---|---|
| `cobble` | Ten courses of worn setts | 1.6 m |
| `brick` | Fourteen courses of Flemish bond | 1.0 m |
| `plaster` | Lime render lined out as ashlar, four courses | 2.0 m |
| `timber` | Five planks with the grain along V, one butt joint each | Unset |
| `slate` | Eight lapped courses, down-roof toward the bottom of the image | 1.5 m |

| File | Encoding | Bevy 0.20.1 field |
|---|---|---|
| `*_albedo.png` | sRGB. No directional light is baked in. Joints and pores are darker. | `base_color_texture` |
| `*_normal.png` | Linear, OpenGL +Y. Flat is 128, 128, 255. | `normal_map_texture` |
| `*_orm.png` | Linear. Red is occlusion, green is roughness and blue is metallic, which is 0 in all five. | `occlusion_texture` and `metallic_roughness_texture`, one handle for both |

When loading them:

- Set `is_srgb = false` for the normal and ORM sheets.
- Use a repeating sampler. Bevy clamps to the edge by default.
- Set `metallic` and `perceptual_roughness` to 1.0. Both multiply the sheet, and their defaults are 0.0 and 0.5.
- Leave `flip_normal_map_y` false and give the mesh tangents.
- Generate mips. The PNGs carry none.

The generator needs only the Python standard library. It writes its own deflate stream, so the bytes do not depend on the zlib build. Name one or more materials to regenerate or check only those.

```sh
python -I -B tools/generate_victorian_pbr_textures.py
python -I -B tools/generate_victorian_pbr_textures.py --check
python -I -B -m unittest discover -s tools -p test_victorian_pbr_textures.py
```
