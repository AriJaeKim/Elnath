// Closed-form Pegoraro-Parker (2009) analytic single-scattering gaslamp air-glow cones (P61).
// Prepass-excluded, AlphaMode::Add, zero raymarch steps, zero discard/derivative calls.
// The pipeline draws back faces with the depth test off, so `scene_limit_m` is what stops the
// glow at opaque surfaces. Without DEPTH_PREPASS nothing hides a lamp behind a wall.
import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_functions::get_world_from_local,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
};
@if(DEPTH_PREPASS)
import bevy_pbr::{prepass::utils::prepass_depth, render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world}};

// Keep in sync with crates/elnath_client/src/cone.rs.
const CONE_MIN_CORE_RADIUS_M: f32 = 0.001;
const CONE_MAX_ANISOTROPY_G: f32 = 0.95;
const CONE_RAY_EPS: f32 = 0.000001;
const CONE_INV_FOUR_PI: f32 = 0.07957747;
// Lamp shape. cone.rs says what each value stands for.
const CONE_CORE_PEAK_GAIN: f32 = 0.87782;
const CONE_UPWARD_WEIGHT: f32 = 0.45;
const CONE_CAP_FADE_M: f32 = 0.30;
const CONE_GLASS_HALF_M: f32 = 0.22;
const CONE_SHAFT_FULL_M: f32 = 0.60;
const CONE_SHAFT_GAIN: f32 = 1.0;
const CONE_SHAFT_HALF_WIDTH_M: f32 = 0.16;
const CONE_SHAFT_SPREAD: f32 = 0.35;

// Matches GaslampConeUniform in cone.rs (48 bytes, 16-byte aligned).
struct GaslampConeUniform {
    // Flame center as a local offset (xyz), which world_from_local moves to world space, and
    // outer boundary radius in unscaled metres (w = 1.1 m).
    center_radius_m: vec4<f32>,
    // Linear amber RGB (xyz) and pre-exposure intensity (w >= 0), CONE_INTENSITY_PER_LUMEN * lumens.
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

// How much of the round glow the lamp lets out along one view ray: 1 through the flame, less above
// it behind the iron cap, more below the glass in rain. Reads the closest approach only, never
// max_dist_m, so an opaque surface can still only take light away.
fn aperture_weight(perp: vec3<f32>, d: vec3<f32>, rain: f32) -> f32 {
    let cap = smoothstep(0.0, CONE_CAP_FADE_M, perp.y);
    let halo = 1.0 - (1.0 - CONE_UPWARD_WEIGHT) * cap;
    let drop_m = max(-perp.y, 0.0);
    // Squared distance between the ray and the vertical axis through the flame. A ray along that
    // axis has no "below", so level_sq also fades the shaft out there.
    let level_sq = d.x * d.x + d.z * d.z;
    let side = perp.z * d.x - perp.x * d.z;
    let side_sq = side * side / max(level_sq, CONE_RAY_EPS);
    let half_width = CONE_SHAFT_HALF_WIDTH_M + CONE_SHAFT_SPREAD * drop_m;
    let across = 1.0 / (1.0 + side_sq / (half_width * half_width));
    let along = smoothstep(CONE_GLASS_HALF_M, CONE_SHAFT_FULL_M, drop_m);
    return halo + CONE_SHAFT_GAIN * clamp(rain, 0.0, 1.0) * level_sq * along * across;
}

// Closed-form Pegoraro-Parker single-scattering air-light integral over the ray-sphere chord.
// Returns scene-referred radiance; `fragment` applies view.exposure.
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

    let half_chord = sqrt(max(disc, 0.0));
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

    // Smooth C^2 radial window vanishing with zero gradient and curvature at the 1.1 m boundary.
    let edge = clamp(disc / r_sq, 0.0, 1.0);
    let edge_window = edge * edge * edge;
    let shape = CONE_CORE_PEAK_GAIN * aperture_weight(perp, d, cone.scatter_params.z);

    // Henyey-Greenstein phase at the chord midpoint, an approximation. Seen from outside, s_mid = 0
    // and g has no directional effect. The midpoint ignores max_dist_m: if it moved with the scene
    // clamp, a wall behind the flame would brighten the glow.
    let g = clamp(cone.scatter_params.y, -CONE_MAX_ANISOTROPY_G, CONE_MAX_ANISOTROPY_G);
    let s_mid = 0.5 * (s0 + half_chord);
    let cos_theta = clamp(-s_mid * inverseSqrt(s_mid * s_mid + a * a), -1.0, 1.0);
    let hg_denom = max(1.0 + g * g - 2.0 * g * cos_theta, 0.0001);
    let phase = CONE_INV_FOUR_PI * (1.0 - g * g) / (hg_denom * sqrt(hg_denom));

    let color = max(cone.color_intensity.rgb, vec3<f32>(0.0));
    return max(
        color * (intensity * sigma_s * phase * air_integral * edge_window * shape),
        vec3<f32>(0.0),
    );
}

// Distance along the view ray to the nearer of the volume's back face and the opaque scene.
// Mirrored by cone.rs::scene_limit_m. With MSAA, sample 0 stands for the pixel.
@if(DEPTH_PREPASS)
fn scene_limit_m(frag_coord: vec4<f32>, back_face_dist_m: f32) -> f32 {
    let depth = prepass_depth(frag_coord, 0u);
    // Reverse Z clears to 0 at infinity: no surface to stop the ray, and no finite position.
    if depth <= 0.0 {
        return back_face_dist_m;
    }
    let scene_m = position_ndc_to_world(frag_coord_to_ndc(vec4<f32>(frag_coord.xy, depth, 1.0)));
    return min(back_face_dist_m, distance(scene_m, view.world_position));
}

@fragment
fn fragment(in: ConeVertexOutput) -> @location(0) vec4<f32> {
    let ray = in.world_position - view.world_position;
    var max_dist_m = length(ray);
    @if(DEPTH_PREPASS) {
        max_dist_m = scene_limit_m(in.clip_position, max_dist_m);
    }
    let radiance = evaluate_analytic_cone(
        view.world_position,
        ray,
        max_dist_m,
        in.lamp_center_m,
    );
    return vec4<f32>(radiance * view.exposure, 0.0);
}
