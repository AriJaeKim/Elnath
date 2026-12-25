// Closed-form Pegoraro-Parker (2009) analytic single-scattering gaslamp air-glow cones (P61).
// Prepass-excluded, AlphaMode::Add, zero raymarch steps, zero discard/derivative calls.
import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_functions::get_world_from_local,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
};

// Keep in sync with crates/elnath_client/src/cone.rs.
const CONE_MIN_CORE_RADIUS_M: f32 = 0.001;
const CONE_MAX_ANISOTROPY_G: f32 = 0.95;
const CONE_RAY_EPS: f32 = 0.000001;
const CONE_INV_FOUR_PI: f32 = 0.07957747;

// Matches GaslampConeUniform in cone.rs (48 bytes, 16-byte aligned).
struct GaslampConeUniform {
    // Local-space offset or world-space flame center (xyz) and outer boundary radius in metres (w = 1.1 m).
    center_radius_m: vec4<f32>,
    // Linear amber RGB (xyz) and radiant intensity scale (w >= 0).
    color_intensity: vec4<f32>,
    // (sigma_s, anisotropy_g, rain_density, core_radius_m).
    scatter_params: vec4<f32>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> cone: GaslampConeUniform;

struct ConeVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) @interpolate(flat) lamp_center_m: vec3<f32>,
}

@vertex
fn vertex(input: Vertex) -> ConeVertexOutput {
    let v = decompress_vertex(input, input.instance_index);
    let world_from_local = get_world_from_local(input.instance_index);
    let world_position = (world_from_local * vec4<f32>(v.position, 1.0)).xyz;
    let lamp_center_m = (world_from_local * vec4<f32>(cone.center_radius_m.xyz, 1.0)).xyz;
    var out: ConeVertexOutput;
    out.clip_position = position_world_to_clip(world_position);
    out.world_position = world_position;
    out.lamp_center_m = lamp_center_m;
    return out;
}

// Closed-form Pegoraro-Parker single-scattering air-light integral over the ray-sphere chord.
// Zero raymarch loops; regularized by r_core > 0 so perpendicular, grazing, and zero-length rays
// stay strictly finite and smoothly clamp to 0 at radius_m (1.1 m).
fn evaluate_analytic_cone(
    ray_origin_m: vec3<f32>,
    ray_dir: vec3<f32>,
    max_dist_m: f32,
    lamp_center_m: vec3<f32>,
) -> vec3<f32> {
    let dir_len_sq = dot(ray_dir, ray_dir);
    let radius = cone.center_radius_m.w;
    let intensity = max(cone.color_intensity.w, 0.0);
    let sigma_s = max(cone.scatter_params.x, 0.0);
    let max_t = max(max_dist_m, 0.0);
    if dir_len_sq <= CONE_RAY_EPS * CONE_RAY_EPS
        || radius <= CONE_RAY_EPS
        || intensity <= 0.0
        || sigma_s <= 0.0
        || max_t <= 0.0
    {
        return vec3<f32>(0.0);
    }

    let d = ray_dir * inverseSqrt(dir_len_sq);
    let u = ray_origin_m - lamp_center_m;
    let t_closest = -dot(u, d);
    // Cancellation-free perpendicular distance from lamp center to view ray.
    let perp = u + d * t_closest;
    let d_perp_sq = dot(perp, perp);
    let r_sq = radius * radius;
    let disc = r_sq - d_perp_sq;
    if disc <= 0.0 {
        return vec3<f32>(0.0);
    }

    let half_chord = sqrt(disc);
    let t_enter = max(t_closest - half_chord, 0.0);
    let t_exit = min(t_closest + half_chord, max_t);
    if t_exit <= t_enter {
        return vec3<f32>(0.0);
    }

    let r_core = max(cone.scatter_params.w, CONE_MIN_CORE_RADIUS_M);
    let a = sqrt(d_perp_sq + r_core * r_core);
    let s0 = t_enter - t_closest;
    let s1 = t_exit - t_closest;
    let air_integral = max(atan(s1 / a) - atan(s0 / a), 0.0) / a;

    // Smooth C^1 radial window vanishing with zero gradient at the 1.1 m boundary.
    let edge = clamp(disc / r_sq, 0.0, 1.0);
    let edge_window = edge * edge;

    // Henyey-Greenstein phase function evaluated at chord midpoint.
    let g = clamp(cone.scatter_params.y, -CONE_MAX_ANISOTROPY_G, CONE_MAX_ANISOTROPY_G);
    let s_mid = 0.5 * (s0 + s1);
    let cos_theta = clamp(-s_mid * inverseSqrt(s_mid * s_mid + a * a), -1.0, 1.0);
    let hg_denom = max(1.0 + g * g - 2.0 * g * cos_theta, 0.0001);
    let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * sqrt(hg_denom));

    let color = max(cone.color_intensity.rgb, vec3<f32>(0.0));
    return max(color * (intensity * sigma_s * phase * air_integral * edge_window), vec3<f32>(0.0));
}

@fragment
fn fragment(in: ConeVertexOutput) -> @location(0) vec4<f32> {
    let ray = in.world_position - view.world_position;
    let max_dist_m = length(ray);
    let radiance = evaluate_analytic_cone(
        view.world_position,
        ray,
        max_dist_m,
        in.lamp_center_m,
    );
    return vec4<f32>(radiance, 0.0);
}
