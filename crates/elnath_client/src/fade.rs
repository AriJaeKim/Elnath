//! LOD crossfades. Two versions of a thing overlap for a few metres and split
//! the pixels between them by interleaved gradient noise. Presentation only.
use bevy::{
    asset::uuid_handle,
    camera::visibility::VisibilityRange,
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::render_resource::AsBindGroup,
    shader::ShaderRef,
};

/// Draws depth and normals for any extension of [`StandardMaterial`].
pub(crate) const PREPASS: Handle<Shader> = uuid_handle!("5d0c3f0e-3a51-4c0b-9b0e-6f3d2c8a7e14");
const PANE: Handle<Shader> = uuid_handle!("c8b7f7a2-51f4-4b7c-8d55-0e6b1a9d4f23");

/// Lamp paper and window glass: the standard material with a crossfade.
pub(crate) type Pane = ExtendedMaterial<StandardMaterial, Fading>;

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, Default)]
pub(crate) struct Fading {}

impl MaterialExtension for Fading {
    fn fragment_shader() -> ShaderRef {
        PANE.into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        PREPASS.into()
    }
}

pub(crate) fn pane(base: StandardMaterial) -> Pane {
    Pane {
        base,
        extension: Fading {},
    }
}

/// The ranges of a near and a far version that swap `start_m` to `end_m` from
/// the camera. Both must stand at the same origin, or the levels differ and
/// pixels go missing. The far one never ends.
pub(crate) fn crossfade(start_m: f32, end_m: f32) -> [VisibilityRange; 2] {
    debug_assert!(0. < start_m && start_m < end_m);
    [
        VisibilityRange {
            start_margin: 0. ..0.,
            end_margin: start_m..end_m,
            use_aabb: false,
        },
        VisibilityRange {
            start_margin: start_m..end_m,
            end_margin: f32::MAX..f32::MAX,
            use_aabb: false,
        },
    ]
}

pub(crate) fn register(app: &mut App) {
    let mut shaders = app.world_mut().resource_mut::<Assets<Shader>>();
    for (handle, source, path) in [
        (
            PREPASS,
            concat!(
                include_str!("fade_prepass.wesl"),
                "\n",
                include_str!("fade.wgsl")
            ),
            "elnath_fade_prepass.wesl",
        ),
        (
            PANE,
            concat!(include_str!("pane.wesl"), "\n", include_str!("fade.wgsl")),
            "elnath_pane.wesl",
        ),
    ] {
        shaders
            .insert(handle.id(), Shader::from_wesl(source, path))
            .unwrap();
    }
    app.add_plugins(MaterialPlugin::<Pane>::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    const FADE_LEVELS: i32 = 16;
    const NOISE: [f32; 3] = [52.982_918, 0.067_110_56, 0.005_837_15];

    fn noise(x: u32, y: u32) -> f32 {
        let inner = NOISE[1] * x as f32 + NOISE[2] * y as f32;
        (NOISE[0] * inner.fract()).fract()
    }

    /// `faded` in fade.wgsl.
    fn faded(x: u32, y: u32, level: i32) -> bool {
        let share = |level: i32| level as f32 / FADE_LEVELS as f32;
        if level < 0 {
            noise(x, y) >= share(level + FADE_LEVELS)
        } else {
            noise(x, y) < share(level)
        }
    }

    /// `get_visibility_range_dither_level` in Bevy's mesh_functions.wesl.
    fn level(range: &VisibilityRange, metres: f32) -> i32 {
        let (start, end) = (&range.start_margin, &range.end_margin);
        let (offset, margin) = if metres >= end.start {
            (0, end)
        } else {
            (-FADE_LEVELS, start)
        };
        let step = (metres - margin.start) / (margin.end - margin.start) * FADE_LEVELS as f32;
        offset + (step.round() as i32).clamp(0, FADE_LEVELS)
    }

    #[test]
    fn a_crossfade_draws_every_pixel_exactly_once() {
        let [near, far] = crossfade(30., 34.);
        for (metres, expected) in [
            (0.5, (0, -16)),
            (29.99, (0, -16)),
            (30., (0, -16)),
            (32., (8, -8)),
            (34., (16, 0)),
            (500., (16, 0)),
        ] {
            assert_eq!((level(&near, metres), level(&far, metres)), expected);
        }
        for step in 0..=160 {
            let metres = 30. + step as f32 * 0.025;
            let (out, into) = (level(&near, metres), level(&far, metres));
            assert_eq!(out - into, FADE_LEVELS, "{metres} m");
            let mut drawn = 0;
            for (x, y) in (0..64).flat_map(|x| (0..64).map(move |y| (x, y))) {
                assert_ne!(faded(x, y, out), faded(x, y, into), "{metres} m, {x} {y}");
                drawn += u32::from(!faded(x, y, out));
            }
            // The grain is even, so coverage follows the distance.
            let share = drawn as f32 / 4096.;
            let expected = 1. - out as f32 / FADE_LEVELS as f32;
            assert!((share - expected).abs() < 0.02, "{metres} m: {share}");
        }
    }

    #[test]
    fn a_whole_surface_keeps_and_an_absent_one_loses_every_pixel() {
        for (x, y) in (0..1920)
            .step_by(7)
            .flat_map(|x| (0..1080).step_by(5).map(move |y| (x, y)))
        {
            assert!((0. ..1.).contains(&noise(x, y)));
            assert!(!faded(x, y, 0));
            assert!(faded(x, y, FADE_LEVELS) && faded(x, y, -FADE_LEVELS));
        }
    }

    #[test]
    fn a_crossfade_keeps_the_dither_on_and_one_origin() {
        let [near, far] = crossfade(36., 40.);
        // Bevy only compiles the dither for ranges that are not abrupt.
        assert!(!near.is_abrupt() && !far.is_abrupt());
        assert!(!near.use_aabb && !far.use_aabb);
        assert_eq!(near.end_margin, far.start_margin);
        assert_eq!(near.start_margin, 0. ..0.);
        assert_eq!(far.end_margin, f32::MAX..f32::MAX);
    }

    #[test]
    fn a_whole_surface_returns_before_the_noise() {
        let shader = include_str!("fade.wgsl");
        let body = shader.split("fn faded(").nth(1).unwrap();
        let early = body.find("if level == 0 {").expect("whole-coverage path");
        assert!(early < body.find("gradient_noise(pixel)").unwrap());
    }

    /// A pass that skips the fade writes depth the color pass never fills.
    #[test]
    fn every_pass_of_a_fading_material_uses_the_same_noise() {
        let noise = include_str!("fade.wgsl");
        assert!(noise.contains(&format!("const FADE_LEVELS = {FADE_LEVELS};")));
        assert!(noise.contains("fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y))"));
        for (name, shader) in [
            ("prepass", include_str!("fade_prepass.wesl")),
            ("pane", include_str!("pane.wesl")),
            ("room", include_str!("room.wesl")),
            ("masonry", include_str!("masonry.wesl")),
            ("forward", include_str!("forward.wesl")),
            ("mask", include_str!("mask.wesl")),
        ] {
            let test = "if faded(in.position.xy, in.visibility_range_dither) {";
            assert_eq!(shader.matches(test).count(), 1, "{name}");
            assert!(!shader.contains("visibility_range_dither("), "{name}");
        }
        assert!(include_str!("impostor.wesl").contains("faded(in.clip.xy, in.fade)"));
    }
}
