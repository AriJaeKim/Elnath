//! Instanced Pegoraro–Parker analytic single-scattering gaslamp cones (`P61`).
//!
//! Presentation only: replaces 24-step 3D froxel raymarching around lit street
//! and forge lanterns with a closed-form `atan` single-scattering ray-sphere
//! integral clamped smoothly to `0` at the `1.1 m` boundary (`detail::GLOW_M`).
//! Prepass-excluded, `AlphaMode::Add`, zero raymarch loops, zero simulation or
//! replay impact.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime caller yet; Wave P2-C presentation-only analytic gaslamp cones"
    )
)]

use crate::{
    atmosphere::GASLAMP_COLOR,
    detail::{Effects, GLOW_M, MIST_CLEAR, MIST_RAIN},
};
use bevy::{
    asset::uuid_handle,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Face, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use std::f32::consts::PI;

const SHADER: Handle<Shader> = uuid_handle!("6e2e2d48-7b5d-4a93-9b8f-2e57c04d81c2");

/// Outer gaslamp air-glow radius in metres (matches `detail::GLOW_M`).
pub(crate) const CONE_RADIUS_M: f32 = GLOW_M;
/// Default regularized flame core radius in metres preventing inverse-square singularity.
pub(crate) const CONE_CORE_RADIUS_M: f32 = 0.18;
/// Minimum flame core radius in metres (keep in sync with `cone.wesl`).
pub(crate) const CONE_MIN_CORE_RADIUS_M: f32 = 0.001;
/// Default Henyey–Greenstein forward-scattering asymmetry (matches `detail::mist`).
pub(crate) const CONE_ANISOTROPY_G: f32 = 0.35;
/// Maximum absolute anisotropy `|g|` preventing denominator collapse (keep in sync with `cone.wesl`).
pub(crate) const CONE_MAX_ANISOTROPY_G: f32 = 0.95;
/// Degenerate ray / radius epsilon in metres (keep in sync with `cone.wesl`).
pub(crate) const CONE_RAY_EPS: f32 = 0.000_001;
/// `1 / (4 * pi)` normalization for the Henyey–Greenstein phase function (keep in sync with `cone.wesl`).
pub(crate) const CONE_INV_FOUR_PI: f32 = 1.0 / (4.0 * PI);
/// Default radiant intensity scale matching `detail::mist` `light_intensity`.
pub(crate) const CONE_DEFAULT_INTENSITY: f32 = 9.0;

/// GPU uniform and additive Bevy [`Material`] for instanced analytic gaslamp cones.
///
/// Layout matches `GaslampConeUniform` in `cone.wesl` (`48 B`, 16-byte aligned).
/// Entities sharing one `Handle<GaslampConeUniform>` with `center_radius_m.xyz == Vec3::ZERO`
/// draw in a single instanced batch using each entity's `Transform` translation as flame center.
#[derive(Asset, TypePath, AsBindGroup, ShaderType, Clone, Copy, Debug, PartialEq)]
#[repr(C, align(16))]
pub(crate) struct GaslampConeUniform {
    /// Local offset or world-space flame center `(x, y, z)` and outer radius `w` (`1.1 m`).
    #[uniform(0)]
    pub(crate) center_radius_m: Vec4,
    /// Linear amber RGB `(r, g, b)` and radiant intensity scale `w` (`>= 0`).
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
    /// Builds a sanitized analytic cone uniform for a light at `center_m`.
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
    pub(crate) fn with_rain(mut self, rain: f32) -> Self {
        let rain_clamped = sanitize_unit(rain);
        self.scatter_params.x = rain_scatter_density(rain_clamped);
        self.scatter_params.z = rain_clamped;
        self
    }
}

impl Material for GaslampConeUniform {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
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
        // Render back faces of the 1.1 m bounding box so the glow stays visible
        // when the camera enters inside the cone radius.
        descriptor.primitive.cull_mode = Some(Face::Front);
        Ok(())
    }
}

/// Registers the `cone.wesl` shader and `MaterialPlugin<GaslampConeUniform>`.
pub(crate) fn register(app: &mut App) {
    let _ = app.world_mut().resource_mut::<Assets<Shader>>().insert(
        SHADER.id(),
        Shader::from_wesl(include_str!("cone.wesl"), "elnath_cone.wesl"),
    );
    app.add_plugins(MaterialPlugin::<GaslampConeUniform>::default());
}

/// Returns whether analytic gaslamp cones are active for the current [`Effects`] level.
#[inline]
pub(crate) const fn cones_enabled(effects: Effects) -> bool {
    effects.glow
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

/// CPU reference evaluator matching `cone.wesl::evaluate_analytic_cone`.
///
/// Computes the closed-form Pegoraro–Parker single-scattering `atan` integral
/// over `[0, max_dist_m]` intersected with the sphere of radius `uniform.center_radius_m.w`,
/// smoothly clamped to `0` at the outer boundary and strictly finite/non-negative across
/// zero-length, perpendicular, interior, or non-finite ray inputs.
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
    let edge_window = edge * edge;

    let g = uniform
        .scatter_params
        .y
        .clamp(-CONE_MAX_ANISOTROPY_G, CONE_MAX_ANISOTROPY_G);
    let s_mid = 0.5 * (s0 + s1);
    let cos_theta = (-s_mid / (s_mid * s_mid + a * a).sqrt()).clamp(-1.0, 1.0);
    let hg_denom = (1.0 + g * g - 2.0 * g * cos_theta).max(1e-4);
    let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * hg_denom.sqrt());

    let color = uniform.color_intensity.truncate().max(Vec3::ZERO);
    let radiance = color * (intensity * sigma_s * phase * air_integral * edge_window);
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
    use bevy::render::render_resource::encase::{ShaderSize, UniformBuffer};
    use std::hint::black_box;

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
                .get(SHADER.id())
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
        let s_mid = 0.5 * ((t_enter - t_closest) + (t_exit - t_closest));
        let g = uniform.scatter_params.y;
        let cos_theta = -s_mid / (s_mid * s_mid + a * a).sqrt();
        let hg_denom = 1.0 + g * g - 2.0 * g * cos_theta;
        let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * hg_denom.sqrt());
        let numerical = uniform.color_intensity.truncate()
            * (uniform.color_intensity.w * uniform.scatter_params.x * phase * quad * edge * edge);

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
            "let edge_window = edge * edge;",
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
                    black_box(Vec3::new(offset, 2.66, 5.0)),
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
