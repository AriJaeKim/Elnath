//! World surfaces share Bevy's forward vertex stage and sun shadow atlas.
use crate::{atmosphere::Air, scenery::Shade};
use bevy::{
    asset::uuid_handle,
    image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

const WORLD: Handle<Shader> = uuid_handle!("e42ce018-d111-4fb7-8358-6b35bb31997f");

const MASK: Handle<Shader> = uuid_handle!("613bb3ac-4003-43a5-88ea-70ac0c279e66");

/// Matches the forward, impostor and shadow cutouts.
pub(crate) const LEAF_CUT: f32 = 0.42;
const FIRST_SOLID: usize = (LEAF_CUT * 255.).ceil() as usize;

/// Search the possible RGBA8 cutoffs in one histogram pass. Equal alphas must
/// move together. On equal error prefer the smallest change to the cutoff.
pub(crate) fn coverage_scale(reference: f32, alpha: impl ExactSizeIterator<Item = u8>) -> f32 {
    // UNORM rounding puts the transition between bytes 107 and 108 at 107.5.
    const EDGE: f32 = FIRST_SOLID as f32 - 0.5;
    const MAX_SCALE: f32 = 4.;
    let target = reference * alpha.len() as f32;
    let mut counts = [0_u32; 257]; // 256 means even opaque texels fail.
    for a in alpha {
        counts[a as usize] += 1;
    }
    let mut solid = 0;
    let mut best = (f32::INFINITY, usize::MAX);
    let mut first = FIRST_SOLID;
    for cutoff in ((EDGE / MAX_SCALE).ceil() as usize..=256).rev() {
        solid += counts[cutoff];
        let score = ((solid as f32 - target).abs(), cutoff.abs_diff(FIRST_SOLID));
        if score < best {
            best = score;
            first = cutoff;
        }
    }
    (EDGE / (first as f32 - 0.5)).min(MAX_SCALE)
}

// The source sheets are square, power-of-two PNGs. Generate the mip chain
// once per sheet so oblique roads and distant roofs stay stable.
pub(crate) fn sheet(bytes: &[u8], srgb: bool) -> Image {
    let mut level = image::load_from_memory(bytes).unwrap().into_rgba8();
    let mut image = tiling(level.clone(), srgb);
    while level.width() > 1 {
        let side = level.width() / 2;
        level = image::imageops::resize(&level, side, side, image::imageops::FilterType::Triangle);
        push_mip(&mut image, level.as_raw().iter().copied());
    }
    image
}

fn tiling(base: image::RgbaImage, srgb: bool) -> Image {
    let mut image = Image::from_dynamic(base.into(), srgb, default());
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        anisotropy_clamp: 4,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

fn push_mip(image: &mut Image, texels: impl Iterator<Item = u8>) {
    image.data.as_mut().unwrap().extend(texels);
    image.texture_descriptor.mip_level_count += 1;
}

/// Halves a square, power-of-two masonry level with a wrapping tent filter, so
/// a tiling sheet still tiles. Weights are 1, 3, 3, 1 on each axis, as in the
/// interior of [`sheet`]. Albedo, normals and roughness all use this footprint.
fn halve<const N: usize>(level: &[[f32; N]], side: usize) -> Vec<[f32; N]> {
    // One axis at a time. Each pass halves the rows and transposes the level.
    let pass = |level: &[[f32; N]], width: usize, height: usize| -> Vec<[f32; N]> {
        (0..width / 2 * height)
            .map(|i| {
                let (x, row) = (i / height * 2, i % height * width);
                let taps = [x + width - 1, x, x + 1, x + 2].map(|x| level[row + x % width]);
                std::array::from_fn(|lane| {
                    let [a, b, c, d] = taps.map(|texel| texel[lane]);
                    (a + 3. * (b + c) + d) * 0.125
                })
            })
            .collect()
    };
    pass(&pass(level, side, side), side, side / 2)
}

fn unorm(value: f32) -> u8 {
    (value * 255.).round() as u8
}

/// Masonry albedo with mips averaged as light, so distant stone keeps the mean
/// brightness of its sheet. Averaging the sRGB bytes darkens it.
pub(crate) fn masonry_albedo(bytes: &[u8]) -> Image {
    let base = image::load_from_memory(bytes).unwrap().into_rgba8();
    let mut side = base.width() as usize;
    let light: [f32; 256] = std::array::from_fn(|v| Srgba::gamma_function(v as f32 / 255.));
    let mut level: Vec<[f32; 4]> = base
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0;
            let [r, g, b] = [r, g, b].map(|v| light[v as usize]);
            [r, g, b, a as f32 / 255.]
        })
        .collect();
    let mut image = tiling(base, true);
    while side > 1 {
        level = halve(&level, side);
        side /= 2;
        push_mip(
            &mut image,
            level.iter().flat_map(|&[r, g, b, a]| {
                let [r, g, b] = [r, g, b].map(|v| unorm(Srgba::gamma_function_inverse(v)));
                [r, g, b, unorm(a)]
            }),
        );
    }
    image
}

/// Largest squared GGX alpha that lost normal detail may add. Matches the
/// screen-space limit of `steadied` in masonry.wesl.
pub(crate) const NORMAL_VARIANCE_MAX: f32 = 0.18;

/// Squared GGX alpha hidden in an averaged unit normal of length `r`. It fits
/// a von Mises-Fisher lobe, whose sharpness is `(3r - r^3) / (1 - r^2)`.
fn normal_variance(r: f32) -> f32 {
    let r = r.clamp(1e-3, 1.);
    (2. * (1. - r * r) / (3. * r - r * r * r)).min(NORMAL_VARIANCE_MAX)
}

fn unit_normal(texel: [u8; 3]) -> Vec3 {
    Vec3::from(texel.map(|v| v as f32 / 127.5 - 1.)).normalize_or(Vec3::Z)
}

/// Masonry normals. Each mip stores the mean unit normal whose length sets the
/// roughness of the same texel in [`masonry_orm`].
pub(crate) fn masonry_normal(bytes: &[u8]) -> Image {
    let base = image::load_from_memory(bytes).unwrap().into_rgba8();
    let mut side = base.width() as usize;
    let mut level: Vec<[f32; 3]> = base
        .pixels()
        .map(|p| unit_normal([p[0], p[1], p[2]]).to_array())
        .collect();
    let mut image = tiling(base, false);
    while side > 1 {
        level = halve(&level, side);
        side /= 2;
        push_mip(
            &mut image,
            level.iter().flat_map(|n| {
                let [x, y, z] = n.map(|v| unorm(v * 0.5 + 0.5));
                [x, y, z, 255]
            }),
        );
    }
    image
}

/// Masonry occlusion, roughness and metallic. Each mip widens its roughness by
/// the spread of the normals it no longer resolves, so far stone does not turn
/// glossy as its normal map flattens. Both sheets must share one size.
pub(crate) fn masonry_orm(bytes: &[u8], normals: &[u8]) -> Image {
    let base = image::load_from_memory(bytes).unwrap().into_rgba8();
    let normals = image::load_from_memory(normals).unwrap().into_rgb8();
    assert_eq!(base.dimensions(), normals.dimensions());
    let mut side = base.width() as usize;
    // Occlusion, squared alpha, metallic, then the unit normal.
    let mut level: Vec<[f32; 6]> = base
        .pixels()
        .zip(normals.pixels())
        .map(|(orm, normal)| {
            let [ao, rough, metal, _] = orm.0.map(|v| v as f32 / 255.);
            let n = unit_normal(normal.0);
            [ao, rough.powi(4), metal, n.x, n.y, n.z]
        })
        .collect();
    let mut image = tiling(base, false);
    while side > 1 {
        level = halve(&level, side);
        side /= 2;
        push_mip(
            &mut image,
            level.iter().flat_map(|&[ao, alpha2, metal, x, y, z]| {
                let widened = alpha2 + normal_variance(Vec3::new(x, y, z).length());
                [
                    unorm(ao),
                    unorm(widened.min(1.).powf(0.25)),
                    unorm(metal),
                    255,
                ]
            }),
        );
    }
    image
}

fn leaf_sheet(bytes: &[u8]) -> Image {
    // Adjust only the finished chain so each triangle filter sees unscaled
    // source texels. Leaf RGB is straight, unlike the tree atlas.
    let mut image = sheet(bytes, true);
    let base_len = image.width() as usize * image.height() as usize;
    let pixels = image.data.as_mut().unwrap().as_chunks_mut::<4>().0;
    let (base, mut rest) = pixels.split_at_mut(base_len);
    let reference =
        base.iter().filter(|p| p[3] as usize >= FIRST_SOLID).count() as f32 / base_len as f32;
    let mut len = base_len;
    while len > 1 {
        len /= 4;
        let (level, tail) = rest.split_at_mut(len);
        let scale = coverage_scale(reference, level.iter().map(|p| p[3]));
        for pixel in level {
            pixel[3] = (pixel[3] as f32 * scale).round() as u8;
        }
        rest = tail;
    }
    image
}

pub fn register(app: &mut App) {
    // Bevy 0.20 links its view, light and shadow modules through WESL.
    let source = concat!(
        include_str!("forward.wesl"),
        include_str!("lantern.wgsl"),
        "\n",
        include_str!("gleam.wgsl"),
        "\n",
        include_str!("mist.wgsl"),
        "\n",
        include_str!("fade.wgsl"),
        "\n",
        include_str!("world.wgsl")
    );
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(WORLD.id(), Shader::from_wesl(source, "elnath_world.wesl"))
        .unwrap();
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            MASK.id(),
            Shader::from_wesl(
                concat!(include_str!("mask.wesl"), "\n", include_str!("fade.wgsl")),
                "elnath_mask.wesl",
            ),
        )
        .unwrap();
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    for (paint, bytes) in [
        (
            Paint::TIMBER,
            include_bytes!("../../../assets/textures/timber.png").as_slice(),
        ),
        (
            Paint::WATER,
            include_bytes!("../../../assets/textures/water.png").as_slice(),
        ),
        (
            Paint::LEAVES,
            include_bytes!("../../../assets/textures/leaves.png").as_slice(),
        ),
        (
            Paint::MEADOW,
            include_bytes!("../../../assets/textures/meadow.png").as_slice(),
        ),
        (
            Paint::PLASTER,
            include_bytes!("../../../assets/textures/plaster.png").as_slice(),
        ),
    ] {
        let image = if paint.surface == Paint::LEAVES.surface {
            leaf_sheet(bytes)
        } else {
            sheet(bytes, paint.surface != Paint::WATER.surface)
        };
        images.insert(paint.texture.id(), image).unwrap();
    }
    app.add_plugins(MaterialPlugin::<Paint>::default());
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct Paint {
    #[uniform(0)]
    color: LinearRgba,
    #[uniform(0)]
    surface: u32,
    // Rain rings on water, from 0 (dry) to 1 (storm).
    #[uniform(0)]
    wet: f32,
    // Kept current by horizon::match_sky.
    #[uniform(0)]
    pub(crate) air: Air,
    #[texture(1)]
    #[sampler(2)]
    texture: Handle<Image>,
}

impl Paint {
    pub fn solid(rgb: u32) -> Self {
        let [_, r, g, b] = rgb.to_be_bytes();
        Self {
            color: Color::srgb_u8(r, g, b).to_linear(),
            ..Self::TIMBER
        }
    }

    // Matches the surface constants in world.wgsl.
    pub const TIMBER: Self = Self::surface(0);
    pub const SKY: Self = Self::surface(1);
    pub const WATER: Self = Self::surface(2);
    pub const LEAVES: Self = Self::surface(3);
    pub const MEADOW: Self = Self::surface(4);
    pub const PLASTER: Self = Self::surface(7);

    const fn surface(surface: u32) -> Self {
        Self {
            color: LinearRgba::WHITE,
            surface,
            wet: 0.,
            air: Air::NEUTRAL,
            // The sky does not sample its binding. Share timber's placeholder.
            texture: Handle::Uuid(
                bevy::asset::uuid::Uuid::from_u128(
                    0x48f1_8f20_caf2_42ea_bb38_731f_4200_0000
                        + if surface == 1 { 0 } else { surface as u128 },
                ),
                std::marker::PhantomData,
            ),
        }
    }

    pub fn tinted(self, rgb: u32) -> Self {
        Self {
            surface: self.surface,
            texture: self.texture,
            ..Self::solid(rgb)
        }
    }
}

// Also catches water streamed in after the weather last changed. Only touch
// stale materials so unchanged ones aren't uploaded again. Reuses its scratch
// buffer so steady-state and wet-transition frames allocate 0 bytes.
pub(crate) fn soak(
    shade: Res<Shade>,
    mut materials: ResMut<Assets<Paint>>,
    mut last_wet: Local<Option<u32>>,
    mut stale: Local<Vec<AssetId<Paint>>>,
) {
    let wet = shade.wet;
    let wet_bits = wet.to_bits();
    if *last_wet == Some(wet_bits) && !materials.is_changed() {
        return;
    }
    stale.clear();
    stale.extend(
        materials
            .iter()
            .filter(|(_, paint)| paint.surface == Paint::WATER.surface && paint.wet != wet)
            .map(|(id, _)| id),
    );
    for id in stale.drain(..) {
        if let Some(mut paint) = materials.get_mut(id) {
            paint.wet = wet;
        }
    }
    *last_wet = Some(wet_bits);
}

impl Material for Paint {
    fn fragment_shader() -> ShaderRef {
        WORLD.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        if self.surface == Self::LEAVES.surface {
            AlphaMode::Mask(LEAF_CUT)
        } else {
            AlphaMode::Opaque
        }
    }

    fn prepass_fragment_shader() -> ShaderRef {
        MASK.into()
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // The dome is seen from inside, and grass blades have two visible sides.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_sim::{TimeOfDay, Weather, WorldClock};

    #[test]
    fn leaf_mips_preserve_cutout_coverage_and_straight_rgb() {
        let bytes = include_bytes!("../../../assets/textures/leaves.png");
        let started = std::time::Instant::now();
        let leaves = leaf_sheet(bytes);
        println!("leaves baked in {:?}", started.elapsed());
        assert_eq!(leaves.data, leaf_sheet(bytes).data);
        let raw = sheet(bytes, true);
        let mut side = leaves.width() as usize;
        let mut reference = 0.;
        let mut offset = 0;
        let pixels = leaves.data.as_ref().unwrap().as_chunks::<4>().0;
        let original = raw.data.as_ref().unwrap().as_chunks::<4>().0;
        assert_eq!(pixels.len(), original.len());
        while side > 0 {
            let end = offset + side * side;
            let level = &pixels[offset..end];
            let source = &original[offset..end];
            let share = |data: &[[u8; 4]]| {
                data.iter().filter(|p| p[3] >= 108).count() as f64 / (side * side) as f64
            };
            if offset == 0 {
                assert_eq!(level, source);
                reference = share(level);
            }
            for (pixel, input) in level.iter().zip(source) {
                assert_eq!(pixel[..3], input[..3]);
                if input[3] == 0 {
                    assert_eq!(pixel[3], 0);
                }
            }
            let before = (share(source) - reference).abs() * 100.;
            let after = (share(level) - reference).abs() * 100.;
            println!("leaf {side}px deviation (pp) {before} -> {after}");
            assert!(after <= before, "{side}px {before} -> {after}");
            if side >= 8 {
                assert!(after <= if side == 8 { 5. } else { 2. }, "{side}px {after}");
            }
            offset = end;
            side /= 2;
        }
        assert_eq!(offset, pixels.len());
    }

    #[test]
    fn coverage_scale_keeps_tied_alphas_together_and_prefers_identity() {
        let alpha = [0, 80, 80, 255];
        assert_eq!(coverage_scale(0.5, alpha.into_iter()), 1.);
        let scale = coverage_scale(0.75, alpha.into_iter());
        assert_eq!(
            alpha.map(|a| (a as f32 * scale).round() as u8),
            [0, 108, 108, 255]
        );
    }

    // CPU copies of `wash`, `meadow_field` and `gold_cover` in the world shader.
    fn wash(p: Vec2) -> f32 {
        fn hash(x: f32, y: f32) -> f32 {
            let [a, b, c] = [x * 0.1031, y * 0.1030, x * 0.0973].map(|v| v - v.floor());
            let d = a * (b + 33.33) + b * (c + 33.33) + c * (a + 33.33);
            let [qx, qy, qz] = [a + d, b + d, c + d];
            let v = (qx + qy) * qz;
            v - v.floor()
        }
        let (i, j) = (p.x.floor(), p.y.floor());
        let ease = |f: f32| f * f * (3. - 2. * f);
        let (u, v) = (ease(p.x - i), ease(p.y - j));
        let mix = |a: f32, b: f32, t: f32| a * (1. - t) + b * t;
        mix(
            mix(hash(i, j), hash(i + 1., j), u),
            mix(hash(i, j + 1.), hash(i + 1., j + 1.), u),
            v,
        )
    }

    fn fleck(p: Vec2) -> f32 {
        f32::from(wash(p * 0.32) + 0.26 * wash(p * 5.) >= 0.83)
    }

    fn gold_cover(p: Vec2, dx: Vec2, dy: Vec2) -> f32 {
        let a = (dx + dy) * 0.25;
        let b = (dx - dy) * 0.25;
        (fleck(p + a) + fleck(p - a) + fleck(p + b) + fleck(p - b)) * 0.25
    }

    /// Mean coverage on an 8x8 midpoint grid across the pixel.
    fn gold_reference(p: Vec2, dx: Vec2, dy: Vec2) -> f32 {
        let at = |i: u8| (f32::from(i) + 0.5) / 8. - 0.5;
        let hits: f32 = (0..64)
            .map(|i| fleck(p + dx * at(i % 8) + dy * at(i / 8)))
            .sum();
        hits / 64.
    }

    const STIPPLE_ORIGINS_M: [Vec2; 2] = [Vec2::new(11.013, 7.019), Vec2::new(18.013, 16.019)];
    const STIPPLE_FOOTPRINTS_M: [f32; 4] = [0.02, 0.05, 0.1, 0.2];
    const STIPPLE_PAN: [f32; 4] = [0., 0.25, 0.5, 0.75];
    const STIPPLE_PIXELS: usize = 16 * 16 * 16;

    /// Errors against the reference, as `[center, four-point]`.
    #[derive(Default)]
    struct Stipple {
        pixels: usize,
        transitions: usize,
        /// Mean absolute coverage error before the pan.
        spatial: [f64; 2],
        /// Mean absolute change in signed error between pan steps.
        pan: [f64; 2],
        /// Mean signed coverage error over the whole pan.
        drift: [f64; 2],
    }

    /// Pixels span `dx` by `dy` metres. The pan moves along `dx`.
    fn stipple(origin: Vec2, dx: Vec2, dy: Vec2) -> Stipple {
        let mut out = Stipple::default();
        for patch in 0..16_u8 {
            let corner = origin + Vec2::new(23. * f32::from(patch % 4), 29. * f32::from(patch / 4));
            for cell in 0..=255_u8 {
                let pixel = corner + dx * f32::from(cell % 16) + dy * f32::from(cell / 16);
                let mut last = None;
                for phase in STIPPLE_PAN {
                    let p = pixel + dx * phase;
                    let truth = gold_reference(p, dx, dy);
                    let error = [fleck(p), gold_cover(p, dx, dy)].map(|c| f64::from(c - truth));
                    for i in 0..2 {
                        out.drift[i] += error[i];
                    }
                    if let Some(last) = last.replace(error) {
                        out.transitions += 1;
                        for i in 0..2 {
                            out.pan[i] += (error[i] - last[i]).abs();
                        }
                    } else {
                        out.pixels += 1;
                        for i in 0..2 {
                            out.spatial[i] += error[i].abs();
                        }
                    }
                }
            }
        }
        out.spatial = out.spatial.map(|e| e / out.pixels as f64);
        out.pan = out.pan.map(|e| e / out.transitions as f64);
        out.drift = out
            .drift
            .map(|e| e / (out.pixels * STIPPLE_PAN.len()) as f64);
        out
    }

    /// Check both origin sets at every footprint, for pixels shaped by `shape`.
    fn check_stipple(name: &str, shape: impl Fn(f32) -> [Vec2; 2]) {
        let (mut groups, mut pixels, mut transitions) = (0, 0, 0);
        for (set, origin) in STIPPLE_ORIGINS_M.into_iter().enumerate() {
            for h in STIPPLE_FOOTPRINTS_M {
                let [dx, dy] = shape(h);
                let Stipple {
                    pixels: seen,
                    transitions: steps,
                    spatial,
                    pan,
                    drift,
                } = stipple(origin, dx, dy);
                let cut = |e: [f64; 2]| 100. * (1. - e[1] / e[0]);
                let label = format!("{name} set {} {:.0} cm", set + 1, h * 100.);
                println!(
                    "{label}: spatial {:.6} -> {:.6} (-{:.1}%), pan {:.6} -> {:.6} (-{:.1}%), \
                     drift {:+.3} -> {:+.3} pp",
                    spatial[0],
                    spatial[1],
                    cut(spatial),
                    pan[0],
                    pan[1],
                    cut(pan),
                    drift[0] * 100.,
                    drift[1] * 100.,
                );
                assert_eq!(
                    (seen, steps),
                    (STIPPLE_PIXELS, 3 * STIPPLE_PIXELS),
                    "{label}"
                );
                // A patch without flecks would pass every check below.
                assert!(spatial[0] > 0. && pan[0] > 0., "{label}");
                assert!(drift[1].abs() <= 0.005, "{label} against the reference");
                assert!(
                    (drift[1] - drift[0]).abs() <= 0.005,
                    "{label} against center"
                );
                if h == 0.02 {
                    assert!(spatial[1] <= spatial[0], "{label}");
                }
                if h >= 0.1 {
                    assert!(cut(pan) >= 30., "{label}");
                }
                groups += 1;
                pixels += seen;
                transitions += steps;
            }
        }
        assert_eq!((groups, pixels, transitions), (8, 32_768, 98_304));
    }

    #[test]
    fn pasture_stipple_steadies_square_pixels() {
        check_stipple("square", |h| [Vec2::new(h, 0.), Vec2::new(0., h)]);
    }

    #[test]
    fn pasture_stipple_steadies_oblique_pixels() {
        // A turned camera looking along the ground at 30 degrees, so each pixel
        // is twice as long as it is wide.
        check_stipple("oblique", |h| {
            let across = Vec2::from_angle(0.6) * h;
            [across, across.perp() * 2.]
        });
    }

    #[test]
    fn pasture_stipple_matches_the_shader() {
        let world = include_str!("world.wgsl");
        assert!(world.contains("var q = fract(p.xyx * vec3<f32>(0.1031, 0.1030, 0.0973));"));
        assert!(world.contains("q += dot(q, q.yzx + 33.33);"));
        assert!(world.contains("return fract((q.x + q.y) * q.z);"));
        assert!(world.contains("let t = f * f * (3.0 - 2.0 * f);"));

        let forward = include_str!("forward.wesl");
        for line in [
            "return wash(p * 0.32) + 0.26 * wash(p * 5.0);",
            "let a = 0.25 * (dx + dy);",
            "let b = 0.25 * (dx - dy);",
            "return dot(step(vec4<f32>(0.83), field), vec4<f32>(0.25));",
            "pigment += vec3<f32>(0.06,0.05,0.0) * gold_cover(p.xz, ground_dx, ground_dy);",
        ] {
            assert_eq!(forward.matches(line).count(), 1, "{line}");
        }
        // Derivatives are undefined after non-uniform returns and discards.
        let (_, body) = forward.split_once("fn fragment(").unwrap();
        let (before, _) = body.split_once("if ").unwrap();
        assert!(before.contains("let ground_dx = dpdx(p.xz);"));
        assert!(before.contains("let ground_dy = dpdy(p.xz);"));
        assert!(!before.contains("return") && !before.contains("discard"));
    }

    fn png(side: u32, texel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(vec![]);
        image::RgbImage::from_fn(side, side, |x, y| image::Rgb(texel(x, y)))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn texels(image: &Image) -> &[[u8; 4]] {
        image.data.as_ref().unwrap().as_chunks::<4>().0
    }

    #[test]
    fn only_masonry_albedo_mips_average_light() {
        let checker = png(4, |x, y| [if (x + y) % 2 == 0 { 255 } else { 0 }; 3]);
        let (stone, shared) = (masonry_albedo(&checker), sheet(&checker, true));
        assert_eq!(texels(&stone)[..16], texels(&shared)[..16]);
        assert_eq!(stone.texture_descriptor.mip_level_count, 3);
        assert!(stone.texture_descriptor.format.is_srgb());
        // Half the light is sRGB 188. The shared filter averages bytes, so it is darker.
        assert!(
            texels(&stone)[16..]
                .iter()
                .all(|p| *p == [188, 188, 188, 255])
        );
        assert!(texels(&shared)[16..].iter().all(|p| p[0] < 170));
    }

    #[test]
    fn shared_sheets_keep_their_filtered_bytes() {
        for (bytes, srgb) in [
            (
                include_bytes!("../../../assets/textures/timber.png").as_slice(),
                true,
            ),
            (
                include_bytes!("../../../assets/textures/water.png").as_slice(),
                false,
            ),
        ] {
            let mut level = image::load_from_memory(bytes).unwrap().into_rgba8();
            let mut expected = level.as_raw().clone();
            while level.width() > 1 {
                let side = level.width() / 2;
                level = image::imageops::resize(
                    &level,
                    side,
                    side,
                    image::imageops::FilterType::Triangle,
                );
                expected.extend_from_slice(level.as_raw());
            }
            assert!(sheet(bytes, srgb).data.unwrap() == expected);
        }
    }

    #[test]
    fn masonry_roughness_widens_only_where_normals_disagree() {
        const ROUGH: u8 = 77;
        let orm = png(4, |_, _| [200, ROUGH, 10]);
        let flat = png(4, |_, _| [128, 128, 255]);
        let tilted = |tilt: u8| {
            png(4, move |x, _| {
                [if x % 2 == 0 { 128 + tilt } else { 128 - tilt }, 128, 230]
            })
        };
        assert!(
            texels(&masonry_orm(&orm, &flat))
                .iter()
                .all(|p| *p == [200, ROUGH, 10, 255])
        );
        let mut last = ROUGH;
        for tilt in [15, 40, 90] {
            let image = masonry_orm(&orm, &tilted(tilt));
            assert!(!image.texture_descriptor.format.is_srgb());
            let pixels = texels(&image);
            assert!(pixels[..16].iter().all(|p| p[1] == ROUGH));
            let far = pixels[20];
            assert!(far[1] > last, "{tilt}: {} {last}", far[1]);
            assert_eq!([far[0], far[2], far[3]], [200, 10, 255]);
            last = far[1];
        }
        for r in [f32::NAN, -1., 0., 0.2, 0.7, 1., 2.] {
            let variance = normal_variance(if r.is_nan() { 0. } else { r });
            assert!((0. ..=NORMAL_VARIANCE_MAX).contains(&variance), "{r}");
        }
        assert_eq!(normal_variance(1.), 0.);
        // For slight tilts of standard deviation s, GGX alpha squared is 2 s^2.
        let s2 = 0.01_f32;
        assert!((normal_variance(1. - s2) - 2. * s2).abs() < 1e-3);
        assert!(
            include_str!("masonry.wesl")
                .contains(&format!("min(2.0 * spread, {NORMAL_VARIANCE_MAX})"))
        );
    }

    #[test]
    fn masonry_roughness_counts_normals_blended_across_blocks() {
        const ROUGH: u8 = 77;
        // Every 2x2 block is uniform, but its neighbours lean the other way.
        let orm = png(8, |_, _| [200, ROUGH, 10]);
        let leaning = |x: u32| if (x / 2).is_multiple_of(2) { 218 } else { 38 };
        for vertical in [false, true] {
            let normals = png(8, |x, y| {
                if vertical {
                    [128, leaning(y), 218]
                } else {
                    [leaning(x), 128, 218]
                }
            });
            let (normal, rough) = (masonry_normal(&normals), masonry_orm(&orm, &normals));
            assert_eq!(normal.texture_descriptor.mip_level_count, 4);
            assert!(!normal.texture_descriptor.format.is_srgb());
            assert_eq!(texels(&normal)[..64], texels(&sheet(&normals, false))[..64]);
            let mut widened = 0;
            for (n, orm) in texels(&normal).iter().zip(texels(&rough)).skip(64) {
                // The stored normal and the stored roughness describe one average.
                let mean = Vec3::from([n[0], n[1], n[2]].map(|v| v as f32 / 127.5 - 1.));
                let alpha2 = (ROUGH as f32 / 255.).powi(4) + normal_variance(mean.length());
                assert!(orm[1].abs_diff(unorm(alpha2.powf(0.25))) <= 1);
                assert!(mean.length() < 0.95 && orm[1] > ROUGH, "{mean} {}", orm[1]);
                widened += 1;
            }
            assert_eq!(widened, 16 + 4 + 1);
        }
    }

    #[test]
    fn masonry_mips_wrap_and_keep_the_mean() {
        // One bright texel in a corner reaches the opposite edges.
        let mut level = vec![[0.; 1]; 16];
        level[0] = [1.];
        let half = halve(&level, 4);
        assert_eq!(half, [[9. / 64.], [3. / 64.], [3. / 64.], [1. / 64.]]);
        assert_eq!(halve(&half, 2), [[1. / 16.]]);
    }

    fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
        let t = ((x - low) / (high - low)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    // CPU copies of `daylight` and `halo` in world.wgsl and of `opposition` in
    // forward.wesl.
    fn daylight(rgb: Vec3) -> f32 {
        smoothstep(0., 0.08, (rgb.x - rgb.z) / rgb.max_element().max(1e-6))
    }

    fn halo(ray: Vec3, sun: Vec3, rgb: Vec3, cloud: f32) -> Vec3 {
        let thin = smoothstep(0.02, 0.12, cloud) * (1. - smoothstep(0.2, 0.6, cloud));
        let up = smoothstep(0., 0.12, sun.y) * smoothstep(0., 0.08, ray.y);
        let strength = thin * up * daylight(rgb);
        let along = ray.dot(sun);
        if strength <= 0. || !(0.8746..=0.9397).contains(&along) {
            return Vec3::ZERO;
        }
        let angle = along.acos().to_degrees();
        let ring = Vec3::from_array([21.75, 22., 22.25].map(|edge| {
            let past = angle - edge;
            smoothstep(-1.2, 0., past) * (1. - smoothstep(0., 5., past))
        }));
        let tint = (rgb / rgb.max_element().max(1e-6)).clamp(Vec3::ZERO, Vec3::ONE);
        0.09 * strength * ring * tint
    }

    fn opposition(meadow: bool, n: Vec3, v: Vec3, sun: Vec3, rgb: Vec3, shadow: f32) -> f32 {
        let along = v.dot(sun).clamp(-1., 1.);
        let half_tan = ((1. - along) / (1. + along).max(1e-4)).sqrt();
        let surge = smoothstep(0.5, 0.9, along) / (1. + half_tan / 0.08);
        let lit = shadow.clamp(0., 1.) * smoothstep(0., 0.2, n.dot(sun)) * daylight(rgb);
        let gain = if meadow { 0.12 } else { 0.08 };
        gain * surge * lit
    }

    /// A unit direction `degrees` above the horizon in the x-y plane.
    fn raised(degrees: f32) -> Vec3 {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Vec3::new(cos, sin, 0.)
    }

    fn key_light(time: TimeOfDay, weather: Weather) -> (Vec3, f32) {
        let shade = sky(weather);
        let shade = Shade { time, ..shade };
        (crate::scenery::palette(shade).1, shade.cloud)
    }

    const TIMES: [TimeOfDay; 5] = [
        TimeOfDay::Dawn,
        TimeOfDay::Morning,
        TimeOfDay::Midday,
        TimeOfDay::Dusk,
        TimeOfDay::Night,
    ];
    const SKIES: [Weather; 4] = [
        Weather::Clear,
        Weather::Breeze,
        Weather::Rain,
        Weather::Storm,
    ];

    #[test]
    fn halo_peaks_at_twenty_two_degrees_and_stays_bounded() {
        let (rgb, cloud) = key_light(TimeOfDay::Midday, Weather::Breeze);
        let sun = raised(51.);
        // Sweep down and up from the sun.
        for side in [-1., 1.] {
            let luma = |a: f32| {
                halo(raised(51. + side * a), sun, rgb, cloud).dot(Vec3::new(0.2126, 0.7152, 0.0722))
            };
            let peak = (0..=600)
                .map(|i| i as f32 * 0.1)
                .max_by(|a, b| luma(*a).total_cmp(&luma(*b)))
                .unwrap();
            assert!((21.7..=22.6).contains(&peak), "{peak}");
            assert!(luma(peak) > 0.05);
            for off in [0., 10., 20., 30., 45., 60.] {
                assert_eq!(luma(off), 0., "{off}");
            }
        }
        // Red sits inside blue.
        let inner = halo(raised(51. - 21.), sun, rgb, cloud);
        assert!(inner.x > inner.z, "{inner}");
    }

    #[test]
    fn halo_needs_thin_cloud_a_day_sun_and_open_sky() {
        let sun = raised(51.);
        let ray = raised(29.);
        for time in TIMES {
            for weather in SKIES {
                let (rgb, cloud) = key_light(time, weather);
                let got = halo(ray, sun, rgb, cloud);
                assert!(got.is_finite());
                assert!(
                    got.min_element() >= 0. && got.max_element() <= 0.09,
                    "{got}"
                );
                match (time, weather) {
                    (TimeOfDay::Night, _) | (_, Weather::Clear | Weather::Storm) => {
                        assert_eq!(got, Vec3::ZERO, "{time:?} {weather:?}");
                    }
                    (_, Weather::Breeze) => assert!(got.x > 0.05, "{time:?} {got}"),
                    (_, Weather::Rain) => assert!(got.x < 0.01, "{time:?} {got}"),
                }
            }
        }
        let (rgb, cloud) = key_light(TimeOfDay::Midday, Weather::Breeze);
        // A sun on or under the horizon, and rays that look below it.
        for elevation in [0., -5., -40.] {
            assert_eq!(halo(raised(22.), raised(elevation), rgb, cloud), Vec3::ZERO);
        }
        assert_eq!(halo(raised(-12.), raised(10.), rgb, cloud), Vec3::ZERO);
        // No jumps as the weather turns or the sun sinks.
        let mut last = halo(ray, sun, rgb, 0.);
        for i in 1..=1000 {
            let next = halo(ray, sun, rgb, i as f32 / 1000.);
            assert!((next - last).abs().max_element() < 0.002);
            last = next;
        }
        for dark in [Vec3::ZERO, Vec3::NEG_ONE] {
            assert_eq!(halo(ray, sun, dark, cloud), Vec3::ZERO);
        }
    }

    #[test]
    fn opposition_surge_is_bounded_and_needs_sunlit_alignment() {
        let sun = raised(51.);
        let (day, _) = key_light(TimeOfDay::Midday, Weather::Clear);
        let (night, _) = key_light(TimeOfDay::Night, Weather::Clear);
        let n = Vec3::Y;
        for (meadow, gain) in [(true, 0.12), (false, 0.08)] {
            let mut last = f32::INFINITY;
            for phase in 0..=180 {
                let v = raised(51. + phase as f32);
                let got = opposition(meadow, n, v, sun, day, 1.);
                assert!(got.is_finite() && (0. ..=gain).contains(&got), "{got}");
                assert!(got <= last + 1e-6, "{phase}");
                if phase >= 60 {
                    assert_eq!(got, 0., "{phase}");
                }
                last = got;
            }
            let full = opposition(meadow, n, sun, sun, day, 1.);
            assert!((full - gain).abs() < 1e-3, "{full}");
            assert!((opposition(meadow, n, sun, sun, day, 0.5) - 0.5 * full).abs() < 1e-6);
            for (n, rgb, shadow) in [(n, day, 0.), (n, night, 1.), (-n, day, 1.)] {
                assert_eq!(opposition(meadow, n, sun, sun, rgb, shadow), 0.);
            }
            // Straight against the sun stays finite.
            assert_eq!(opposition(meadow, n, -sun, sun, day, 1.), 0.);
        }
    }

    #[test]
    fn halo_and_surge_match_the_shaders() {
        let world = include_str!("world.wgsl");
        let forward = include_str!("forward.wesl");
        for (shader, line) in [
            (
                world,
                "return smoothstep(0.0, 0.08, (sun_rgb.r - sun_rgb.b) / max(peak, 1e-6));",
            ),
            (world, "const HALO_GAIN = 0.09;"),
            (
                world,
                "const HALO_EDGE_DEG = vec3<f32>(21.75, 22.0, 22.25);",
            ),
            (world, "const HALO_RISE_DEG = 1.2;"),
            (world, "const HALO_FALL_DEG = 5.0;"),
            (world, "const HALO_COS_OUT = 0.8746;"),
            (world, "const HALO_COS_IN = 0.9397;"),
            (
                world,
                "let thin = smoothstep(0.02, 0.12, cloud) * (1.0 - smoothstep(0.2, 0.6, cloud));",
            ),
            (
                world,
                "let up = smoothstep(0.0, 0.12, sun.y) * smoothstep(0.0, 0.08, ray.y);",
            ),
            (
                world,
                "var color = heavens(ray, 0.0) + halo(ray, sun, sun_rgb, cloud);",
            ),
            (forward, "const SURGE_WIDTH = 0.08;"),
            (forward, "const MEADOW_SURGE = 0.12;"),
            (forward, "const LEAF_SURGE = 0.08;"),
            (
                forward,
                "let surge = smoothstep(0.5, 0.9, along) / (1.0 + half_tan / SURGE_WIDTH);",
            ),
            (
                forward,
                "let lit = saturate(shadow) * smoothstep(0.0, 0.2, dot(n, sun)) * daylight(sun_rgb);",
            ),
            (forward, "var lit = color * day * (1.0 + surge);"),
            (
                forward,
                "let cloud = saturate((paint.air.veil.y - FULL_HAZE) / OVERCAST_HAZE);",
            ),
        ] {
            assert_eq!(shader.matches(line).count(), 1, "{line}");
        }
        // The overcast share read from the air is the sky's own.
        assert!(forward.contains("const OVERCAST_HAZE = 0.05;"));
        for weather in SKIES {
            let air = crate::atmosphere::Air::at(sky(weather), default());
            // Far past the full haze distance only its strength is left.
            let cloud = (air.veil_at(1000.) - 0.94) / 0.05;
            assert!(
                (cloud - sky(weather).cloud).abs() < 1e-4,
                "{weather:?} {cloud}"
            );
        }
    }

    fn sky(weather: Weather) -> Shade {
        let clock = WorldClock::at(42, 0);
        WorldClock { weather, ..clock }.into()
    }

    #[test]
    fn rain_rings_streamed_water_and_clear_skies_calm_it() {
        let mut app = App::new();
        app.init_resource::<Assets<Paint>>()
            .add_systems(Update, soak);
        let mut materials = app.world_mut().resource_mut::<Assets<Paint>>();
        let water = materials.add(Paint::WATER);
        let timber = materials.add(Paint::TIMBER);
        for weather in [
            Weather::Clear,
            Weather::Rain,
            Weather::Storm,
            Weather::Breeze,
        ] {
            app.insert_resource(sky(weather));
            app.update();
            let materials = app.world().resource::<Assets<Paint>>();
            let wet = materials.get(&water).unwrap().wet;
            if matches!(weather, Weather::Rain | Weather::Storm) {
                assert!(wet > 0.);
            } else {
                assert_eq!(wet, 0.);
            }
            assert_eq!(materials.get(&timber).unwrap().wet, 0.);
        }
    }

    #[test]
    fn steady_state_and_wet_transition_soak_allocate_zero_heap() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Paint>()
            .init_resource::<Meter>()
            .edit_schedule(Update, |s| {
                s.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            })
            .add_systems(Update, (meter_start, soak, meter_stop).chain());

        let (water_a, water_b, timber) = {
            let mut materials = app.world_mut().resource_mut::<Assets<Paint>>();
            (
                materials.add(Paint::WATER),
                materials.add(Paint::WATER),
                materials.add(Paint::TIMBER),
            )
        };
        app.insert_resource(sky(Weather::Rain));

        // Warm up the reused scratch buffer and Bevy's asset event queue across
        // one change and one steady frame.
        app.update();
        app.update();

        // Steady-state ticks must perform 0 heap allocations.
        app.world_mut().resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "steady-state paint::soak must perform 0 heap allocations"
        );

        // Continuous wet-transition ticks must also reuse the scratch buffer with 0 allocs.
        app.world_mut().resource_mut::<Meter>().allocs = 0;
        for i in 1..=60 {
            app.world_mut().resource_mut::<Shade>().wet = i as f32 / 60.;
            app.update();
        }
        assert_eq!(
            app.world().resource::<Meter>().allocs,
            0,
            "wet-transition paint::soak must perform 0 heap allocations"
        );
        {
            let materials = app.world().resource::<Assets<Paint>>();
            assert!((materials.get(&water_a).unwrap().wet - 1.).abs() < 1e-6);
            assert!((materials.get(&water_b).unwrap().wet - 1.).abs() < 1e-6);
            assert_eq!(materials.get(&timber).unwrap().wet, 0.);
        }

        // Newly streamed water material is still caught when weather has not changed.
        let streamed = app
            .world_mut()
            .resource_mut::<Assets<Paint>>()
            .add(Paint::WATER);
        app.update();
        assert!(
            (app.world()
                .resource::<Assets<Paint>>()
                .get(&streamed)
                .unwrap()
                .wet
                - 1.)
                .abs()
                < 1e-6
        );
    }
}
