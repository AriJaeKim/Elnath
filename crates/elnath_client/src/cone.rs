//! Instanced Pegoraro–Parker analytic single-scattering gaslamp cones (`P61`).
//!
//! Presentation only: replaces 24-step 3D froxel raymarching around lit street
//! and forge lanterns with a closed-form `atan` single-scattering ray-sphere
//! integral clamped smoothly to `0` at the `1.1 m` boundary (`detail::GLOW_M`).
//! Prepass-excluded, `AlphaMode::Add`, zero raymarch loops, zero simulation or
//! replay impact.
//!
//! Caller contract:
//!
//! - The camera needs a `DepthPrepass`. The pipeline turns the depth test off and
//!   `cone.wesl` ends each view ray at the prepass depth instead. Without that
//!   pass, a lamp behind a wall glows through it, and so does one behind an opaque
//!   material that skips the prepass.
//! - Intensity is in scene units before exposure. Pass a lamp's current lumens
//!   through [`cone_intensity_from_lumens`]; `cone.wesl` applies `view.exposure`.
//!
//! Approximation: the phase function is evaluated once, at the chord midpoint. Seen
//! from outside the volume that is the closest approach (`s_mid = 0`), where the
//! phase does not depend on the view direction. Forward scattering only shows with
//! the camera inside. The midpoint ignores opaque surfaces, so that a surface can
//! only take light away; a wall behind the flame must not brighten the glow.
//!
//! The lamp's shape is one more factor per ray, [`aperture_weight`]: the iron cap dims the
//! halo above the flame and rain adds a shaft below the glass. It reads only the closest
//! approach, never the scene depth, so the same occlusion rule holds.

use crate::{
    atmosphere::{GASLAMP_COLOR, STREET_LUMENS},
    detail::{Effects, GLOW_M, MIST_CLEAR, MIST_RAIN},
    shaders::{self, CONE},
};
use bevy::{
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, CompareFunction, Face, RenderPipelineDescriptor, ShaderType,
        SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use std::f32::consts::PI;

/// Outer gaslamp air-glow radius in metres (matches `detail::GLOW_M`).
pub(crate) const CONE_RADIUS_M: f32 = GLOW_M;
/// Default regularized flame core radius in metres preventing inverse-square singularity.
///
/// Small enough that the half-peak disk ends near the edge of the `0.46 m` iron cap.
pub(crate) const CONE_CORE_RADIUS_M: f32 = 0.16;
/// Minimum flame core radius in metres (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_MIN_CORE_RADIUS_M: f32 = 0.001;
/// Default Henyey–Greenstein forward-scattering asymmetry (matches `detail::mist`).
pub(crate) const CONE_ANISOTROPY_G: f32 = 0.35;
/// Maximum absolute anisotropy `|g|` preventing denominator collapse (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_MAX_ANISOTROPY_G: f32 = 0.95;
/// Degenerate ray / radius epsilon in metres (keep in sync with `cone.wesl`).
pub(crate) const CONE_RAY_EPS: f32 = 0.000_001;
/// `1 / (4 * pi)` normalization for the Henyey–Greenstein phase function (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_INV_FOUR_PI: f32 = 1.0 / (4.0 * PI);
/// Keeps the peak through the flame at the level of the former `0.18 m` core:
/// `(atan(R / 0.18) / 0.18) / (atan(R / 0.16) / 0.16)` with `R = 1.1` (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_CORE_PEAK_GAIN: f32 = 0.877_82;
/// Share of the glow left above the flame, where the iron cap blocks the glass (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_UPWARD_WEIGHT: f32 = 0.45;
/// Height in metres above the flame where [`CONE_UPWARD_WEIGHT`] is reached (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_CAP_FADE_M: f32 = 0.30;
/// Half the height of the lit glass in metres; the rain shaft starts below it (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_GLASS_HALF_M: f32 = 0.22;
/// Drop in metres below the flame where the rain shaft reaches full weight (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_SHAFT_FULL_M: f32 = 0.60;
/// Extra weight on the shaft axis in full rain (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_SHAFT_GAIN: f32 = 1.0;
/// Half-width of the shaft in metres at the flame (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_SHAFT_HALF_WIDTH_M: f32 = 0.16;
/// Growth of the shaft half-width per metre of drop (keep in sync with `cone.wesl`).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "CPU reference constant mirrored in cone.wesl")
)]
pub(crate) const CONE_SHAFT_SPREAD: f32 = 0.35;
/// Cone intensity per lamp lumen, matching the magnitude of `detail::mist`.
///
/// `FogVolume` lights its air with `lumens / (4 * pi)` candela times its
/// `light_intensity` (`9.0`) and `scattering` (`0.3`), and applies no phase
/// function to point lights. The cone's phase carries its own `1 / (4 * pi)`,
/// so only `9.0 * 0.3` is left.
pub(crate) const CONE_INTENSITY_PER_LUMEN: f32 = 9.0 * 0.3;
/// Pre-exposure intensity of a fully lit street lamp (`4300 lm`).
pub(crate) const CONE_DEFAULT_INTENSITY: f32 = cone_intensity_from_lumens(STREET_LUMENS);

/// Marks an analytic Pegoraro–Parker gaslamp cone mesh bound to a [`crate::atmosphere::Lantern`].
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct GaslampCone {
    /// The parent lantern entity whose `PointLight.intensity` drives this cone.
    pub(crate) lamp: Entity,
    /// Rest-position [`crate::svf_gi::PlazaSvfGi`] shelter contrast gain sampled once at spawn/attach.
    pub(crate) shelter_gain: f32,
}

/// GPU uniform and additive Bevy [`Material`] for instanced analytic gaslamp cones.
///
/// Layout matches `GaslampConeUniform` in `cone.wesl` (`48 B`, 16-byte aligned).
/// Entities can share one `Handle<GaslampConeUniform>` with `center_radius_m.xyz == Vec3::ZERO`
/// and take their flame center from each entity's `Transform`. The transparent phase sorts by
/// distance and batches only neighbors, so another transparent mesh between two lamps splits
/// their batch. One draw for every lamp is the best case, not a guarantee.
#[derive(Asset, TypePath, AsBindGroup, ShaderType, Clone, Copy, Debug, PartialEq)]
#[repr(C, align(16))]
pub(crate) struct GaslampConeUniform {
    /// Flame center `(x, y, z)` as an offset in the entity's local space, and outer radius `w`
    /// (`1.1 m`).
    ///
    /// `cone.wesl` moves the offset to world space with `world_from_local`, so it equals a world
    /// position only under an identity `Transform`. An entity placed by its `Transform` must use
    /// [`GaslampConeUniform::instanced`], or the lamp position is applied twice. The radius is not
    /// scaled, so keep the `Transform` scale at 1. [`evaluate_analytic_cone`] has no transform
    /// and reads the offset as a world position.
    #[uniform(0)]
    pub(crate) center_radius_m: Vec4,
    /// Linear amber RGB `(r, g, b)` and pre-exposure intensity `w` (`>= 0`) from
    /// [`cone_intensity_from_lumens`].
    #[uniform(0)]
    pub(crate) color_intensity: Vec4,
    /// `(sigma_s, anisotropy_g, rain_density, core_radius_m)`.
    #[uniform(0)]
    pub(crate) scatter_params: Vec4,
}

impl Default for GaslampConeUniform {
    fn default() -> Self {
        Self::for_gaslamp(Vec3::ZERO, CONE_DEFAULT_INTENSITY, 0.0)
    }
}

impl GaslampConeUniform {
    /// Builds a sanitized analytic cone uniform for a light at `center_m`, an offset in the
    /// entity's local space. See [`GaslampConeUniform::center_radius_m`].
    pub(crate) fn new(
        center_m: Vec3,
        radius_m: f32,
        color: LinearRgba,
        intensity: f32,
        rain: f32,
    ) -> Self {
        let rain_clamped = sanitize_unit(rain);
        let sigma_s = rain_scatter_density(rain_clamped);
        let rgb = Vec3::new(
            sanitize_non_neg(color.red),
            sanitize_non_neg(color.green),
            sanitize_non_neg(color.blue),
        );
        Self {
            center_radius_m: sanitize_vec3(center_m).extend(sanitize_non_neg(radius_m)),
            color_intensity: rgb.extend(sanitize_non_neg(intensity)),
            scatter_params: Vec4::new(sigma_s, CONE_ANISOTROPY_G, rain_clamped, CONE_CORE_RADIUS_M),
        }
    }

    /// Standard Victorian amber gaslamp cone at `center_m` with outer radius `1.1 m`.
    ///
    /// On the GPU, a nonzero `center_m` needs an entity with an identity `Transform`.
    pub(crate) fn for_gaslamp(center_m: Vec3, intensity: f32, rain: f32) -> Self {
        Self::new(
            center_m,
            CONE_RADIUS_M,
            GASLAMP_COLOR.to_linear(),
            intensity,
            rain,
        )
    }

    /// Shared instanced material whose flame center comes from each entity's `Transform`.
    pub(crate) fn instanced(intensity: f32, rain: f32) -> Self {
        Self::for_gaslamp(Vec3::ZERO, intensity, rain)
    }

    /// Returns a copy updated for a new rain/storm factor in `[0, 1]`.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "builder helper exercised in cone unit tests")
    )]
    pub(crate) fn with_rain(mut self, rain: f32) -> Self {
        let rain_clamped = sanitize_unit(rain);
        self.scatter_params.x = rain_scatter_density(rain_clamped);
        self.scatter_params.z = rain_clamped;
        self
    }
}

impl Material for GaslampConeUniform {
    fn vertex_shader() -> ShaderRef {
        CONE.into()
    }

    fn fragment_shader() -> ShaderRef {
        CONE.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Add
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        draw_back_faces_over_scene(descriptor);
        Ok(())
    }
}

/// Draws back faces, so the glow stays when the camera is inside the volume, and
/// draws them over everything. A depth test would drop the whole glow wherever the
/// lantern, its post or a wall stands in front of the back face. `cone.wesl` ends
/// the ray at that surface instead.
fn draw_back_faces_over_scene(descriptor: &mut RenderPipelineDescriptor) {
    descriptor.primitive.cull_mode = Some(Face::Front);
    if let Some(depth) = &mut descriptor.depth_stencil {
        depth.depth_compare = Some(CompareFunction::Always);
        depth.depth_write_enabled = Some(false);
    }
}

/// Registers the `cone.wesl` shader and `MaterialPlugin<GaslampConeUniform>`.
pub(crate) fn register(app: &mut App) {
    shaders::insert(app, &CONE);
    app.add_plugins(MaterialPlugin::<GaslampConeUniform>::default());
}

/// Returns whether analytic gaslamp cones are active for the current [`Effects`] level.
///
/// Only the depth prepass stops a cone at a wall, so a cone needs glow and one of the
/// effects that make `detail.rs` add that prepass.
#[inline]
pub(crate) const fn cones_enabled(effects: Effects) -> bool {
    effects.glow && (effects.occlusion || effects.contact)
}

/// Pre-exposure cone intensity for a lamp's current output in lumens.
///
/// Linear, so a `6400 lm` forge lamp glows `6400 / 4300` as bright as a street lamp.
#[inline]
pub(crate) const fn cone_intensity_from_lumens(lumens: f32) -> f32 {
    CONE_INTENSITY_PER_LUMEN * lumens
}

/// Maps normalized rain/storm strength `[0, 1]` to medium scattering coefficient `sigma_s`.
#[inline]
pub(crate) fn rain_scatter_density(rain: f32) -> f32 {
    let r = sanitize_unit(rain);
    MIST_CLEAR + (MIST_RAIN - MIST_CLEAR) * r
}

/// Builds a 12-triangle bounding cube enclosing the `radius_m` analytic sphere.
pub(crate) fn cone_volume_mesh(radius_m: f32) -> Mesh {
    let r = if radius_m.is_finite() && radius_m > CONE_RAY_EPS {
        radius_m
    } else {
        CONE_RADIUS_M
    };
    Cuboid::from_length(2.0 * r).into()
}

/// CPU reference for `cone.wesl::scene_limit_m`: the distance along the view ray to
/// the nearer of the volume's back face and the opaque scene.
///
/// `scene_ndc` is the pixel's NDC position with its reverse-Z prepass depth, where
/// `0` is the empty sky.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "CPU reference for cone.wesl verified in unit tests"
    )
)]
#[inline]
pub(crate) fn scene_limit_m(
    world_from_clip: Mat4,
    camera_m: Vec3,
    scene_ndc: Vec3,
    back_face_dist_m: f32,
) -> f32 {
    if scene_ndc.z <= 0.0 {
        return back_face_dist_m;
    }
    let scene_m = world_from_clip.project_point3(scene_ndc);
    back_face_dist_m.min(scene_m.distance(camera_m))
}

/// CPU reference for `cone.wesl::aperture_weight`: how much of the round glow the lamp
/// lets out along one view ray. `1` through the flame, less above it, more below in rain.
///
/// `perp` runs from the flame to the closest point of the ray and `d` is the unit ray.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "CPU reference for cone.wesl verified in unit tests"
    )
)]
#[inline]
pub(crate) fn aperture_weight(perp: Vec3, d: Vec3, rain: f32) -> f32 {
    let cap = smoothstep(0.0, CONE_CAP_FADE_M, perp.y);
    let halo = 1.0 - (1.0 - CONE_UPWARD_WEIGHT) * cap;
    let drop_m = (-perp.y).max(0.0);
    // Squared distance between the ray and the vertical axis through the flame. A ray along
    // that axis has no "below", so `level_sq` also fades the shaft out there.
    let level_sq = d.x * d.x + d.z * d.z;
    let side = perp.z * d.x - perp.x * d.z;
    let side_sq = side * side / level_sq.max(CONE_RAY_EPS);
    let half_width = CONE_SHAFT_HALF_WIDTH_M + CONE_SHAFT_SPREAD * drop_m;
    let across = 1.0 / (1.0 + side_sq / (half_width * half_width));
    let along = smoothstep(CONE_GLASS_HALF_M, CONE_SHAFT_FULL_M, drop_m);
    halo + CONE_SHAFT_GAIN * rain.clamp(0.0, 1.0) * level_sq * along * across
}

/// WGSL `smoothstep` for `low < high`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "CPU reference for cone.wesl verified in unit tests"
    )
)]
#[inline]
fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// CPU reference evaluator matching `cone.wesl::evaluate_analytic_cone`.
///
/// Returns scene-referred radiance; `cone.wesl::fragment` then applies `view.exposure`.
///
/// Computes the closed-form Pegoraro–Parker single-scattering `atan` integral
/// over `[0, max_dist_m]` intersected with the sphere of radius `uniform.center_radius_m.w`,
/// smoothly clamped to `0` at the outer boundary and strictly finite/non-negative across
/// zero-length, perpendicular, interior, or non-finite ray inputs.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "CPU reference for cone.wesl verified in unit tests"
    )
)]
#[inline]
pub(crate) fn evaluate_analytic_cone(
    ray_origin_m: Vec3,
    ray_dir: Vec3,
    max_dist_m: f32,
    uniform: &GaslampConeUniform,
) -> Vec3 {
    if !ray_origin_m.is_finite()
        || !ray_dir.is_finite()
        || !max_dist_m.is_finite()
        || !uniform.center_radius_m.is_finite()
        || !uniform.color_intensity.is_finite()
        || !uniform.scatter_params.is_finite()
    {
        return Vec3::ZERO;
    }

    let dir_len_sq = ray_dir.length_squared();
    let radius = uniform.center_radius_m.w;
    let intensity = uniform.color_intensity.w.max(0.0);
    let sigma_s = uniform.scatter_params.x.max(0.0);
    let max_t = max_dist_m.max(0.0);
    if dir_len_sq <= CONE_RAY_EPS * CONE_RAY_EPS
        || radius <= CONE_RAY_EPS
        || intensity <= 0.0
        || sigma_s <= 0.0
        || max_t <= 0.0
    {
        return Vec3::ZERO;
    }

    let d = ray_dir / dir_len_sq.sqrt();
    let lamp_center_m = uniform.center_radius_m.truncate();
    let u = ray_origin_m - lamp_center_m;
    let t_closest = -u.dot(d);
    // Cancellation-free perpendicular distance from lamp center to view ray.
    let perp = u + d * t_closest;
    let d_perp_sq = perp.dot(perp);
    let r_sq = radius * radius;
    let disc = r_sq - d_perp_sq;
    if disc <= 0.0 {
        return Vec3::ZERO;
    }

    let half_chord = disc.sqrt();
    let t_enter = (t_closest - half_chord).max(0.0);
    let t_exit = (t_closest + half_chord).min(max_t);
    if t_exit <= t_enter {
        return Vec3::ZERO;
    }

    let r_core = uniform.scatter_params.w.max(CONE_MIN_CORE_RADIUS_M);
    let a = (d_perp_sq + r_core * r_core).sqrt();
    let s0 = t_enter - t_closest;
    let s1 = t_exit - t_closest;
    let air_integral = ((s1 / a).atan() - (s0 / a).atan()).max(0.0) / a;

    let edge = (disc / r_sq).clamp(0.0, 1.0);
    let edge_window = edge * edge * edge;
    let shape = CONE_CORE_PEAK_GAIN * aperture_weight(perp, d, uniform.scatter_params.z);

    let g = uniform
        .scatter_params
        .y
        .clamp(-CONE_MAX_ANISOTROPY_G, CONE_MAX_ANISOTROPY_G);
    let s_mid = 0.5 * (s0 + half_chord);
    let cos_theta = (-s_mid / (s_mid * s_mid + a * a).sqrt()).clamp(-1.0, 1.0);
    let hg_denom = (1.0 + g * g - 2.0 * g * cos_theta).max(1e-4);
    let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * hg_denom.sqrt());

    let color = uniform.color_intensity.truncate().max(Vec3::ZERO);
    let radiance = color * (intensity * sigma_s * phase * air_integral * edge_window * shape);
    if radiance.is_finite() {
        radiance.max(Vec3::ZERO)
    } else {
        Vec3::ZERO
    }
}

#[inline]
fn sanitize_vec3(v: Vec3) -> Vec3 {
    Vec3::new(
        if v.x.is_finite() { v.x } else { 0.0 },
        if v.y.is_finite() { v.y } else { 0.0 },
        if v.z.is_finite() { v.z } else { 0.0 },
    )
}

#[inline]
fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[inline]
fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atmosphere::{FORGE_LUMENS, PAPER_M};
    use bevy::{
        camera::CameraProjection,
        light::FogVolume,
        render::render_resource::{
            DepthStencilState, TextureFormat,
            encase::{ShaderSize, UniformBuffer},
        },
    };
    use std::hint::black_box;

    #[test]
    fn parked_lamp_rebuilds_scatter_from_current_rain() {
        for (intensity, rain, sigma_bits) in [
            (2.0_f32, 1.0_f32, 0x3ed7_0a3d),
            (0.0, 0.0, 0x3e23_d70a),
            (2.0, 0.25, 0x3e66_6666),
            (0.0, 0.0, 0x3e23_d70a),
            (2.0, 0.75, 0x3eb5_c28f),
            (2.0, 0.0, 0x3e23_d70a),
        ] {
            let uniform = GaslampConeUniform::instanced(intensity, rain);
            assert_eq!(uniform.center_radius_m, Vec4::new(0.0, 0.0, 0.0, 1.1));
            assert_eq!(uniform.color_intensity.w, intensity);
            assert_eq!(
                uniform.scatter_params,
                Vec4::new(f32::from_bits(sigma_bits), 0.35, rain, 0.16)
            );
        }
    }

    #[test]
    fn uniform_alignment_size_and_material_flags() {
        assert_eq!(std::mem::align_of::<GaslampConeUniform>(), 16);
        assert_eq!(std::mem::size_of::<GaslampConeUniform>(), 48);
        assert_eq!(GaslampConeUniform::SHADER_SIZE.get(), 48);

        let uniform = GaslampConeUniform::for_gaslamp(
            Vec3::new(12.0, 2.66, 8.0),
            CONE_DEFAULT_INTENSITY,
            0.5,
        );
        let mut bytes = UniformBuffer::new(Vec::<u8>::new());
        bytes.write(&uniform).unwrap();
        assert_eq!(bytes.into_inner().len(), 48);

        assert_eq!(uniform.alpha_mode(), AlphaMode::Add);
        assert!(!GaslampConeUniform::enable_prepass());
        assert!(!GaslampConeUniform::enable_shadows());
        assert!(cones_enabled(Effects::FULL));
        assert!(!cones_enabled(Effects::NONE));
        for (occlusion, contact, glow, cones) in [
            (false, false, false, false),
            (false, false, true, false),
            (false, true, false, false),
            (false, true, true, true),
            (true, false, false, false),
            (true, false, true, true),
            (true, true, false, false),
            (true, true, true, true),
        ] {
            let effects = Effects {
                occlusion,
                contact,
                glow,
            };
            assert_eq!(
                cones_enabled(effects),
                cones,
                "{occlusion} {contact} {glow}"
            );
        }

        let inst = GaslampConeUniform::instanced(CONE_DEFAULT_INTENSITY, 0.0);
        assert_eq!(inst.center_radius_m.truncate(), Vec3::ZERO);
        assert_eq!(inst.center_radius_m.w, CONE_RADIUS_M);

        let mesh = cone_volume_mesh(CONE_RADIUS_M);
        assert!(mesh.count_vertices() > 0);

        let mut app = App::new();
        app.add_plugins(AssetPlugin::default());
        app.init_asset::<Shader>();
        register(&mut app);
        assert!(
            app.world()
                .resource::<Assets<Shader>>()
                .get(CONE.id())
                .is_some()
        );
        assert!(
            app.world()
                .contains_resource::<Assets<GaslampConeUniform>>()
        );
    }

    #[test]
    fn analytic_cone_peaks_at_flame_and_vanishes_smoothly_at_outer_radius() {
        let lamp = Vec3::new(0.0, 2.66, 0.0);
        let uniform = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 0.0);

        let eval_at_offset = |d_perp_m: f32| -> Vec3 {
            let origin = Vec3::new(d_perp_m, lamp.y, 6.0);
            let dir = Vec3::NEG_Z;
            evaluate_analytic_cone(origin, dir, 20.0, &uniform)
        };

        let peak = eval_at_offset(0.0);
        assert!(
            peak.x > peak.y && peak.y > peak.z && peak.z > 0.0,
            "expected warm amber peak at flame center, got {peak:?}"
        );

        let mut prev_luma = peak.length();
        for step in 1..=11 {
            let d_perp = step as f32 * 0.1;
            let cur = eval_at_offset(d_perp);
            let cur_luma = cur.length();
            assert!(
                cur_luma < prev_luma || (d_perp >= CONE_RADIUS_M && cur_luma == 0.0),
                "radiance must decrease monotonically with d_perp={d_perp}: cur={cur_luma} prev={prev_luma}"
            );
            prev_luma = cur_luma;
        }

        // Exact zero at and beyond the 1.1 m outer radius.
        assert_eq!(eval_at_offset(CONE_RADIUS_M), Vec3::ZERO);
        assert_eq!(eval_at_offset(CONE_RADIUS_M + 0.05), Vec3::ZERO);

        // Smooth C^1 decay near the outer radius (< 1% of peak at 1.05 m).
        let near_edge = eval_at_offset(1.05);
        assert!(
            near_edge.length() < 0.01 * peak.length(),
            "expected smooth vanishing near 1.1 m edge: near_edge={near_edge:?} peak={peak:?}"
        );
    }

    #[test]
    fn analytic_cone_is_monotonically_denser_in_rain_and_storm() {
        let lamp = Vec3::new(4.0, 2.66, -3.0);
        let origin = Vec3::new(4.25, 2.5, 2.0);
        let dir = Vec3::NEG_Z;

        let base = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 0.0);
        let levels = [0.0_f32, 0.25, 0.5, 0.75, 1.0];
        let mut prev = Vec3::ZERO;
        let mut clear = Vec3::ZERO;
        let mut storm = Vec3::ZERO;
        for &rain in &levels {
            let u = base.with_rain(rain);
            let rad = evaluate_analytic_cone(origin, dir, 15.0, &u);
            assert!(
                rad.x > prev.x && rad.y > prev.y && rad.z > prev.z,
                "expected monotonic rain increase at rain={rain}: rad={rad:?} prev={prev:?}"
            );
            if rain == 0.0 {
                clear = rad;
            }
            if rain == 1.0 {
                storm = rad;
            }
            prev = rad;
        }

        let ratio = storm.x / clear.x;
        let expected_ratio = MIST_RAIN / MIST_CLEAR;
        assert!(
            (ratio - expected_ratio).abs() < 1e-4,
            "storm/clear scatter ratio mismatch: got {ratio}, expected {expected_ratio}"
        );
    }

    #[test]
    fn analytic_cone_is_finite_and_non_negative_across_degenerate_and_extreme_rays() {
        let lamp = Vec3::new(10.0, 2.66, 10.0);
        let normal = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 0.5);

        let degenerate_uniform = GaslampConeUniform {
            center_radius_m: Vec4::new(lamp.x, lamp.y, lamp.z, CONE_RADIUS_M),
            color_intensity: Vec4::new(1.0, 0.6, 0.2, CONE_DEFAULT_INTENSITY),
            scatter_params: Vec4::new(MIST_RAIN, 10.0, 1.0, 0.0),
        };
        let nan_uniform = GaslampConeUniform {
            center_radius_m: Vec4::NAN,
            color_intensity: Vec4::splat(f32::INFINITY),
            scatter_params: Vec4::splat(f32::NEG_INFINITY),
        };

        let cases = [
            // Zero-length view ray.
            (lamp + Vec3::Z * 2.0, Vec3::ZERO, 10.0, &normal),
            // Sub-epsilon view ray.
            (
                lamp + Vec3::Z * 2.0,
                Vec3::new(1e-9, 0.0, 0.0),
                10.0,
                &normal,
            ),
            // Strictly perpendicular ray starting at closest approach (u . D == 0).
            (lamp + Vec3::X * 0.4, Vec3::Z, 10.0, &normal),
            // Camera directly at the flame center.
            (lamp, Vec3::Y, 10.0, &normal),
            // Camera looking directly away from the lamp.
            (lamp + Vec3::Z * 2.0, Vec3::Z, 10.0, &normal),
            // Zero and negative max_dist_m.
            (lamp + Vec3::Z * 2.0, Vec3::NEG_Z, 0.0, &normal),
            (lamp + Vec3::Z * 2.0, Vec3::NEG_Z, -5.0, &normal),
            // Extreme far ray.
            (lamp + Vec3::Z * 1e6, Vec3::NEG_Z, 2e6, &normal),
            // Zero core_radius_m and extreme anisotropy g = 10.
            (lamp + Vec3::Z * 2.0, Vec3::NEG_Z, 10.0, &degenerate_uniform),
            // Non-finite origins, directions, max_dist, and uniform.
            (Vec3::NAN, Vec3::NEG_Z, 10.0, &normal),
            (lamp, Vec3::splat(f32::INFINITY), 10.0, &normal),
            (lamp, Vec3::NEG_Z, f32::NAN, &normal),
            (lamp, Vec3::NEG_Z, f32::INFINITY, &normal),
            (lamp + Vec3::Z * 2.0, Vec3::NEG_Z, 10.0, &nan_uniform),
        ];

        for (idx, (origin, dir, max_d, u)) in cases.iter().enumerate() {
            let out = evaluate_analytic_cone(*origin, *dir, *max_d, u);
            assert!(
                out.is_finite() && out.min_element() >= 0.0,
                "case {idx} produced invalid radiance {out:?}"
            );
        }

        // Perpendicular ray at closest approach inside the sphere must produce positive finite glow.
        let perp = evaluate_analytic_cone(lamp + Vec3::X * 0.4, Vec3::Z, 10.0, &normal);
        assert!(perp.length() > 0.0 && perp.is_finite());

        // Ray starting at flame center must also stay finite and positive.
        let at_flame = evaluate_analytic_cone(lamp, Vec3::Y, 10.0, &normal);
        assert!(at_flame.length() > 0.0 && at_flame.is_finite());
    }

    #[test]
    fn analytic_cone_matches_numerical_midpoint_quadrature() {
        // Verify exact agreement between the closed-form atan integral and high-resolution
        // numerical midpoint quadrature along an oblique partial-chord ray.
        let lamp = Vec3::new(1.5, 2.66, -0.7);
        let uniform = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 0.4);
        let origin = Vec3::new(1.9, 2.3, 1.4);
        let dir = Vec3::new(-0.15, 0.2, -0.96).normalize();
        let max_dist_m = 2.6;

        let analytic = evaluate_analytic_cone(origin, dir, max_dist_m, &uniform);
        assert!(analytic.length() > 0.0);

        // Compute the same chord and integrate 1 / ((t - t_c)^2 + a^2) via 2000-step midpoint rule.
        let u = origin - lamp;
        let t_closest = -u.dot(dir);
        let perp = u + dir * t_closest;
        let d_perp_sq = perp.dot(perp);
        let r_sq = CONE_RADIUS_M * CONE_RADIUS_M;
        let disc = r_sq - d_perp_sq;
        let half = disc.sqrt();
        let t_enter = (t_closest - half).max(0.0);
        let t_exit = (t_closest + half).min(max_dist_m);
        let r_core = uniform.scatter_params.w;
        let a = (d_perp_sq + r_core * r_core).sqrt();

        let steps = 2000;
        let dt = (t_exit - t_enter) / steps as f32;
        let mut quad = 0.0_f32;
        for i in 0..steps {
            let s = (t_enter + (i as f32 + 0.5) * dt) - t_closest;
            quad += dt / (s * s + a * a);
        }

        let edge = (disc / r_sq).clamp(0.0, 1.0);
        let s_mid = 0.5 * ((t_enter - t_closest) + half);
        let g = uniform.scatter_params.y;
        let cos_theta = -s_mid / (s_mid * s_mid + a * a).sqrt();
        let hg_denom = 1.0 + g * g - 2.0 * g * cos_theta;
        let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * hg_denom.sqrt());
        let numerical = uniform.color_intensity.truncate()
            * (uniform.color_intensity.w * uniform.scatter_params.x * phase * quad)
            * edge.powi(3)
            * CONE_CORE_PEAK_GAIN
            * aperture_weight(perp, dir, uniform.scatter_params.z);

        let rel_err = (analytic - numerical).length() / numerical.length().max(1e-6);
        assert!(
            rel_err < 1e-4,
            "analytic ({analytic:?}) diverged from quadrature ({numerical:?}), rel_err={rel_err}"
        );
    }

    #[test]
    fn analytic_cone_cpu_vs_wgsl_contract_parity_and_zero_raymarch() {
        let shader = include_str!("cone.wesl");
        for expected in [
            "struct GaslampConeUniform",
            "center_radius_m: vec4<f32>,",
            "color_intensity: vec4<f32>,",
            "scatter_params: vec4<f32>,",
            "const CONE_MIN_CORE_RADIUS_M: f32 = 0.001;",
            "const CONE_MAX_ANISOTROPY_G: f32 = 0.95;",
            "const CONE_RAY_EPS: f32 = 0.000001;",
            "const CONE_INV_FOUR_PI: f32 = 0.07957747;",
            "fn evaluate_analytic_cone(",
            "let perp = u + d * t_closest;",
            "atan(s1 / a) - atan(s0 / a)",
            "let edge_window = edge * edge * edge;",
            "let s_mid = 0.5 * (s0 + half_chord);",
        ] {
            assert!(
                shader.contains(expected),
                "cone.wesl missing expected contract token: {expected}"
            );
        }
        // Zero raymarch loops, zero discard, and prepass-excluded.
        for forbidden in ["for (", "while (", "loop {", "discard;", "PREPASS_PIPELINE"] {
            assert!(
                !shader.contains(forbidden),
                "cone.wesl must not contain forbidden token: {forbidden}"
            );
        }
        assert!((CONE_INV_FOUR_PI - 0.079_577_47).abs() < 1e-7);
    }

    #[test]
    fn pipeline_never_depth_rejects_or_writes_the_volume() {
        // What Bevy hands a blended material: reverse-Z test on, depth writes off.
        let mut descriptor = RenderPipelineDescriptor {
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::GreaterEqual),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        };
        draw_back_faces_over_scene(&mut descriptor);
        assert_eq!(descriptor.primitive.cull_mode, Some(Face::Front));
        let depth = descriptor.depth_stencil.unwrap();
        assert_eq!(depth.depth_compare, Some(CompareFunction::Always));
        assert_eq!(depth.depth_write_enabled, Some(false));

        let mut no_depth = RenderPipelineDescriptor::default();
        draw_back_faces_over_scene(&mut no_depth);
        assert_eq!(no_depth.depth_stencil, None);

        // `specialize` needs a render device, so check that it calls the helper.
        let source = include_str!("cone.rs").replace("\r\n", "\n");
        let (_, specialize) = source.split_once("    fn specialize(").unwrap();
        let (body, _) = specialize.split_once("\n    }\n").unwrap();
        assert!(body.contains("draw_back_faces_over_scene(descriptor);"));
    }

    #[test]
    fn glow_stops_at_the_nearest_opaque_surface() {
        let lamp = PAPER_M;
        let camera = lamp + Vec3::new(0.0, 0.0, 4.0);
        let uniform = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 0.0);
        // Bevy's own reverse-Z projection; an unrotated camera looks down -Z at the lamp.
        let clip_from_world =
            PerspectiveProjection::default().get_clip_from_view() * Mat4::from_translation(-camera);
        let world_from_clip = clip_from_world.inverse();

        // A ray 5 cm off the flame, through the back face of the volume.
        let back = lamp + Vec3::new(0.05, 0.0, -CONE_RADIUS_M);
        let ray = back - camera;
        let back_dist = ray.length();
        let ndc =
            |distance: f32| clip_from_world.project_point3(camera + ray.normalize() * distance);
        let limit = |scene_ndc: Vec3| scene_limit_m(world_from_clip, camera, scene_ndc, back_dist);
        let glow = |max_dist_m: f32| evaluate_analytic_cone(camera, ray, max_dist_m, &uniform);
        let open = glow(back_dist);

        // The front of the lantern's 0.3 m paper box, inside the volume.
        let paper_dist = 4.0 - 0.15;
        let paper = ndc(paper_dist);
        assert!(
            paper.z > ndc(back_dist).z,
            "a reverse-Z test would reject the back face behind the paper"
        );
        assert!((limit(paper) - paper_dist).abs() < 1e-3);
        let before_paper = glow(limit(paper));
        assert!(before_paper.x > 0.05 * open.x && before_paper.x < 0.5 * open.x);

        // A wall inside the volume but behind the flame hides less of the glow.
        let wall_behind = glow(limit(ndc(4.5)));
        assert!(wall_behind.x > before_paper.x && wall_behind.x < open.x);

        // Moving a surface away from the camera never dims the glow, so none brightens it.
        let mut last = Vec3::ZERO;
        for step in 0..=80 {
            let next = glow(limit(ndc(2.5 + step as f32 * 0.05)));
            assert!(next.x >= last.x && next.x <= open.x * 1.0001, "step {step}");
            last = next;
        }

        // A wall in front of the volume hides it, and one past it changes nothing.
        assert_eq!(glow(limit(ndc(2.0))), Vec3::ZERO);
        assert_eq!(limit(ndc(30.0)), back_dist);

        // Empty sky has reverse-Z depth 0.
        assert_eq!(limit(paper.with_z(0.0)), back_dist);
        assert_eq!(glow(limit(paper.with_z(0.0))), open);
    }

    #[test]
    fn intensity_scales_with_lumens_and_matches_the_fog_volume() {
        let mut world = World::new();
        let mist = world.spawn(crate::detail::mist()).id();
        let fog = world.get::<FogVolume>(mist).unwrap();
        assert_eq!(
            CONE_INTENSITY_PER_LUMEN,
            fog.light_intensity * fog.scattering
        );
        assert_eq!(CONE_ANISOTROPY_G, fog.scattering_asymmetry);
        assert_eq!(MIST_CLEAR, fog.density_factor);

        let glow = |lumens: f32| {
            let uniform = GaslampConeUniform::instanced(cone_intensity_from_lumens(lumens), 0.0);
            evaluate_analytic_cone(Vec3::Z * 4.0, Vec3::NEG_Z, 10.0, &uniform)
        };
        let ratio = glow(FORGE_LUMENS) / glow(STREET_LUMENS);
        assert!((ratio - Vec3::splat(FORGE_LUMENS / STREET_LUMENS)).length() < 1e-4);
        assert_eq!(glow(0.0), Vec3::ZERO);
    }

    #[test]
    fn shader_clamps_to_scene_depth_and_applies_exposure() {
        // Git may check the shader out with CRLF line endings.
        let shader = include_str!("cone.wesl").replace("\r\n", "\n");
        for (expected, count) in [
            (
                "@if(DEPTH_PREPASS)\nimport bevy_pbr::{prepass::utils::prepass_depth,",
                1,
            ),
            ("@if(DEPTH_PREPASS)\nfn scene_limit_m(", 1),
            ("if depth <= 0.0 {\n        return back_face_dist_m;", 1),
            (
                "return min(back_face_dist_m, distance(scene_m, view.world_position));",
                1,
            ),
            (
                "var max_dist_m = length(ray);\n    @if(DEPTH_PREPASS) {\n        \
                 max_dist_m = scene_limit_m(in.clip_position, max_dist_m);\n    }",
                1,
            ),
            ("return vec4<f32>(radiance * view.exposure, 0.0);", 1),
            ("* view.exposure", 1),
        ] {
            assert_eq!(shader.matches(expected).count(), count, "{expected}");
        }
    }

    /// Red radiance seen level through the point `(x, y)` metres from the flame.
    fn seen_at(uniform: &GaslampConeUniform, x: f32, y: f32) -> f32 {
        evaluate_analytic_cone(Vec3::new(x, y, 4.0), Vec3::NEG_Z, 10.0, uniform).x
    }

    /// The glow before the lamp shaping: a round `0.18 m` core with a squared edge.
    fn round_glow_at(uniform: &GaslampConeUniform, x: f32, y: f32) -> f32 {
        let d_sq = x * x + y * y;
        let half = (CONE_RADIUS_M * CONE_RADIUS_M - d_sq).max(0.0).sqrt();
        let a = (d_sq + 0.18 * 0.18).sqrt();
        let edge = half * half / (CONE_RADIUS_M * CONE_RADIUS_M);
        let g = CONE_ANISOTROPY_G;
        let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (1.0 + g * g).powf(1.5);
        let [red, sigma_s] = [uniform.color_intensity.x, uniform.scatter_params.x];
        red * uniform.color_intensity.w * sigma_s * phase * 2.0 * (half / a).atan() / a
            * edge
            * edge
    }

    /// Sums `value(x, y, radius)` over a centred 1 cm grid across the glow.
    fn over_disk(value: impl Fn(f32, f32, f32) -> f32) -> f32 {
        let mut sum = 0.0;
        for i in -110..110 {
            for j in -110..110 {
                let [x, y] = [i, j].map(|n| (n as f32 + 0.5) * 0.01);
                sum += value(x, y, x.hypot(y));
            }
        }
        sum
    }

    #[test]
    fn glow_below_the_glass_outweighs_the_halo_above_in_matched_annuli() {
        for rain in [0.0, 0.5, 1.0] {
            let uniform = GaslampConeUniform::instanced(CONE_DEFAULT_INTENSITY, rain);
            for inner in [0.1, 0.22, 0.4, 0.6, 0.8] {
                let half_ring = |side: f32| {
                    over_disk(|x, y, r| {
                        if y * side > 0.0 && (inner..inner + 0.2).contains(&r) {
                            seen_at(&uniform, x, y)
                        } else {
                            0.0
                        }
                    })
                };
                let [below, above] = [half_ring(-1.0), half_ring(1.0)];
                assert!(
                    below > 1.1 * above,
                    "rain {rain}, ring {inner}: {below} {above}"
                );
                assert!(
                    above > 0.2 * below,
                    "the upward halo stays: {above} {below}"
                );
            }
        }
    }

    #[test]
    fn core_peak_holds_while_the_bright_disk_uncovers_the_ironwork() {
        for rain in [0.0, 1.0] {
            let uniform = GaslampConeUniform::instanced(CONE_DEFAULT_INTENSITY, rain);
            let peak = seen_at(&uniform, 0.0, 0.0);
            let old_peak = round_glow_at(&uniform, 0.0, 0.0);
            assert!((peak / old_peak - 1.0).abs() < 1e-3, "{peak} {old_peak}");

            // Area brighter than a share of the peak, against the former round glow.
            for share in [0.4, 0.5, 0.6] {
                let level = share * old_peak;
                let area = over_disk(|x, y, _| f32::from(seen_at(&uniform, x, y) > level));
                let old = over_disk(|x, y, _| f32::from(round_glow_at(&uniform, x, y) > level));
                let drop = 1.0 - area / old;
                println!("rain {rain}: area above {share} of peak drops {drop:.3}");
                assert!(
                    (0.25..=0.40).contains(&drop),
                    "rain {rain}, {share}: {drop}"
                );
            }
        }

        // Light laid over the cap and base plates in dry air.
        let dry = GaslampConeUniform::instanced(CONE_DEFAULT_INTENSITY, 0.0);
        let ring = |r: f32| f32::from((0.23..0.35).contains(&r));
        let now = over_disk(|x, y, r| ring(r) * seen_at(&dry, x, y));
        let old = over_disk(|x, y, r| ring(r) * round_glow_at(&dry, x, y));
        let drop = 1.0 - now / old;
        println!("ironwork ring light drops {drop:.3}");
        assert!((0.25..=0.40).contains(&drop), "{drop}");
    }

    #[test]
    fn rain_steadily_grows_a_narrow_shaft_below_the_glass() {
        let below = Vec3::NEG_Y * 0.6;
        let weight = |perp, rain| aperture_weight(perp, Vec3::NEG_Z, rain);
        assert_eq!(weight(below, 0.0), 1.0);
        for step in 1..=20 {
            let [last, rain] = [step - 1, step].map(|n| n as f32 / 20.0);
            assert!(weight(below, rain) > weight(below, last), "rain {rain}");
            // Nothing is added through the flame, beside it or above it.
            for perp in [Vec3::ZERO, Vec3::X * 0.5, Vec3::Y * 0.5] {
                assert_eq!(weight(perp, rain), weight(perp, 0.0));
            }
        }
        assert!(weight(below + Vec3::X * 0.5, 1.0) < weight(below, 1.0) - 0.4);

        // The shaft fades down from the flame without a second bright spot.
        let storm = GaslampConeUniform::instanced(CONE_DEFAULT_INTENSITY, 1.0);
        for cm in 1..=110 {
            let [upper, lower] = [cm - 1, cm].map(|n| seen_at(&storm, 0.0, n as f32 * -0.01));
            assert!(lower <= upper, "{cm} cm: {lower} {upper}");
        }

        // Straight down the shaft there is no side, and turning there never jumps.
        let mut last = aperture_weight(below, Vec3::Y, 1.0);
        assert_eq!(last, 1.0);
        for step in 1..=900 {
            let (sin, cos) = (step as f32 / 900.0 * PI / 2.0).sin_cos();
            let d = Vec3::new(0.0, cos, -sin);
            let next = aperture_weight(below - d * below.dot(d), d, 1.0);
            assert!((next - last).abs() < 0.02, "step {step}: {next} {last}");
            last = next;
        }
    }

    #[test]
    fn occluded_interior_and_near_plane_views_stay_finite() {
        let lamp = PAPER_M;
        let uniform = GaslampConeUniform::for_gaslamp(lamp, CONE_DEFAULT_INTENSITY, 1.0);
        let projection = PerspectiveProjection::default();
        let near = projection.near;
        let directions = [
            Vec3::NEG_Z,
            Vec3::Z,
            Vec3::X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::new(0.3, -0.8, -0.5),
        ]
        .map(Vec3::normalize);

        // Walk through the whole volume, so its back faces and the flame cross the near plane.
        for step in -30..=30 {
            for offset in [Vec3::ZERO, Vec3::NEG_Y * 0.5, Vec3::Y * 0.3] {
                let camera = lamp + offset + Vec3::Z * (step as f32 * 0.05);
                for d in directions {
                    let up = if d.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
                    let view = Transform::from_translation(camera).looking_to(d, up);
                    let clip_from_world =
                        projection.get_clip_from_view() * view.to_matrix().inverse();
                    let world_from_clip = clip_from_world.inverse();
                    let mut last = Vec3::ZERO;
                    for depth_m in [near, near * 1.01, 0.5, 1.0, 2.0, 4.0] {
                        let ndc = clip_from_world.project_point3(camera + d * depth_m);
                        let limit = scene_limit_m(world_from_clip, camera, ndc, 3.0);
                        assert!((limit - depth_m.min(3.0)).abs() < 1e-2, "{limit} {depth_m}");
                        let glow = evaluate_analytic_cone(camera, d, limit, &uniform);
                        assert!(glow.is_finite() && glow.min_element() >= 0.0);
                        assert!(glow.x >= last.x, "a farther surface dimmed the glow");
                        last = glow;
                    }
                }
            }
        }

        // From outside, a wall in front hides the halo, the core and the shaft alike.
        for y in [-0.8, -0.5, 0.0, 0.3, 0.8] {
            let camera = lamp + Vec3::new(0.0, y, 4.0);
            for wall_m in [near, 1.0, 2.8] {
                assert_eq!(
                    evaluate_analytic_cone(camera, Vec3::NEG_Z, wall_m, &uniform),
                    Vec3::ZERO
                );
            }
            assert!(evaluate_analytic_cone(camera, Vec3::NEG_Z, 8.0, &uniform).x > 0.0);
        }
    }

    #[test]
    fn cpu_and_shader_share_constants_clipping_and_shape() {
        let shader = include_str!("cone.wesl").replace("\r\n", "\n");
        let source = include_str!("cone.rs").replace("\r\n", "\n");
        let (source, _) = source.split_once("#[cfg(test)]\nmod tests").unwrap();
        for (name, value) in [
            ("CONE_MIN_CORE_RADIUS_M", CONE_MIN_CORE_RADIUS_M),
            ("CONE_MAX_ANISOTROPY_G", CONE_MAX_ANISOTROPY_G),
            ("CONE_RAY_EPS", CONE_RAY_EPS),
            ("CONE_INV_FOUR_PI", CONE_INV_FOUR_PI),
            ("CONE_CORE_PEAK_GAIN", CONE_CORE_PEAK_GAIN),
            ("CONE_UPWARD_WEIGHT", CONE_UPWARD_WEIGHT),
            ("CONE_CAP_FADE_M", CONE_CAP_FADE_M),
            ("CONE_GLASS_HALF_M", CONE_GLASS_HALF_M),
            ("CONE_SHAFT_FULL_M", CONE_SHAFT_FULL_M),
            ("CONE_SHAFT_GAIN", CONE_SHAFT_GAIN),
            ("CONE_SHAFT_HALF_WIDTH_M", CONE_SHAFT_HALF_WIDTH_M),
            ("CONE_SHAFT_SPREAD", CONE_SHAFT_SPREAD),
        ] {
            let (_, rest) = shader.split_once(&format!("const {name}: f32 = ")).unwrap();
            let in_shader: f32 = rest.split_once(';').unwrap().0.parse().unwrap();
            assert!(
                (in_shader - value).abs() <= 1e-7,
                "{name}: {in_shader} {value}"
            );
        }
        for (cpu, gpu) in [
            (
                "let t_enter = (t_closest - half_chord).max(0.0);",
                "let t_enter = max(t_closest - half_chord, 0.0);",
            ),
            (
                "let t_exit = (t_closest + half_chord).min(max_t);",
                "let t_exit = min(t_closest + half_chord, max_t);",
            ),
            ("if t_exit <= t_enter {", "if t_exit <= t_enter {"),
            (
                "back_face_dist_m.min(scene_m.distance(camera_m))",
                "return min(back_face_dist_m, distance(scene_m, view.world_position));",
            ),
            (
                "let cap = smoothstep(0.0, CONE_CAP_FADE_M, perp.y);",
                "let cap = smoothstep(0.0, CONE_CAP_FADE_M, perp.y);",
            ),
            (
                "let halo = 1.0 - (1.0 - CONE_UPWARD_WEIGHT) * cap;",
                "let halo = 1.0 - (1.0 - CONE_UPWARD_WEIGHT) * cap;",
            ),
            (
                "let drop_m = (-perp.y).max(0.0);",
                "let drop_m = max(-perp.y, 0.0);",
            ),
            (
                "let level_sq = d.x * d.x + d.z * d.z;",
                "let level_sq = d.x * d.x + d.z * d.z;",
            ),
            (
                "let side = perp.z * d.x - perp.x * d.z;",
                "let side = perp.z * d.x - perp.x * d.z;",
            ),
            (
                "let side_sq = side * side / level_sq.max(CONE_RAY_EPS);",
                "let side_sq = side * side / max(level_sq, CONE_RAY_EPS);",
            ),
            (
                "let half_width = CONE_SHAFT_HALF_WIDTH_M + CONE_SHAFT_SPREAD * drop_m;",
                "let half_width = CONE_SHAFT_HALF_WIDTH_M + CONE_SHAFT_SPREAD * drop_m;",
            ),
            (
                "let across = 1.0 / (1.0 + side_sq / (half_width * half_width));",
                "let across = 1.0 / (1.0 + side_sq / (half_width * half_width));",
            ),
            (
                "let along = smoothstep(CONE_GLASS_HALF_M, CONE_SHAFT_FULL_M, drop_m);",
                "let along = smoothstep(CONE_GLASS_HALF_M, CONE_SHAFT_FULL_M, drop_m);",
            ),
            (
                "halo + CONE_SHAFT_GAIN * rain.clamp(0.0, 1.0) * level_sq * along * across",
                "return halo + CONE_SHAFT_GAIN * clamp(rain, 0.0, 1.0) * level_sq * along * across;",
            ),
            (
                "let edge_window = edge * edge * edge;",
                "let edge_window = edge * edge * edge;",
            ),
            (
                "CONE_CORE_PEAK_GAIN * aperture_weight(perp, d, uniform.scatter_params.z);",
                "CONE_CORE_PEAK_GAIN * aperture_weight(perp, d, cone.scatter_params.z);",
            ),
            (
                "phase * air_integral * edge_window * shape);",
                "phase * air_integral * edge_window * shape),",
            ),
        ] {
            assert_eq!(source.matches(cpu).count(), 1, "cone.rs: {cpu}");
            assert_eq!(shader.matches(gpu).count(), 1, "cone.wesl: {gpu}");
        }
    }

    #[test]
    fn analytic_cone_eval_is_zero_alloc() {
        let uniform =
            GaslampConeUniform::for_gaslamp(Vec3::new(0.0, 2.66, 0.0), CONE_DEFAULT_INTENSITY, 0.5);
        let _ = black_box(evaluate_analytic_cone(
            Vec3::new(0.2, 2.6, 4.0),
            Vec3::NEG_Z,
            10.0,
            &uniform,
        ));
        let mut sum = Vec3::ZERO;
        let alloc_count = crate::heap::allocs(|| {
            for i in 0..1024_u32 {
                let offset = (i % 16) as f32 * 0.07;
                sum += evaluate_analytic_cone(
                    black_box(Vec3::new(offset, 2.66 - offset, 5.0)),
                    black_box(Vec3::NEG_Z),
                    black_box(12.0),
                    black_box(&uniform),
                );
            }
        });
        assert_eq!(
            alloc_count, 0,
            "evaluate_analytic_cone must perform 0 heap allocations"
        );
        assert!(sum.is_finite() && sum.length() > 0.0);
    }
}
