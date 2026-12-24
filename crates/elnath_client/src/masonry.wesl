import bevy_pbr::render::{
    clustered_forward as clusters,
    forward_io::VertexOutput,
    mesh_view_bindings::{clustered_lights, fog, globals, lights, view},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::apply_pbr_lighting,
    pbr_lighting::{D_GGX, V_SmithGGXCorrelated, F_Schlick_vec, F_AB, EnvBRDFApprox},
};
@if(CONTACT_SHADOWS && DEPTH_PREPASS)
import bevy_pbr::{ssr::raymarch, render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture}, render::view_transformations::position_world_to_ndc};

// Matches Weathered in masonry.rs.
struct Weathered {
    air: Air,
    // Rain film, from 0 (dry) to 1 (storm).
    wet: f32,
    // How far a soaked surface darkens, from 0 (metal) to 1 (open stone).
    porosity: f32,
    // Share of level ground that can hold standing water.
    pooling: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> masonry: Weathered;

// Bevy lights a white surface facing the noon sun to 4.9 at the default
// exposure. The painted world and the characters sit near 1.2.
const EXPOSURE_MATCH = 0.25;
const SKY_FILL = vec3<f32>(0.27, 0.33, 0.42);
const GROUND_FILL = vec3<f32>(0.11, 0.11, 0.115);
// Rings are smaller than a pixel beyond this distance in metres.
const RING_FADE_M = vec2<f32>(7.0, 16.0);
const WET_F0 = 0.02;

// Widens a highlight by the normal's spread across the pixel, so wet stones
// and slate edges do not sparkle as the camera pans.
fn steadied(n: vec3<f32>, perceptual: f32) -> f32 {
    let dx = dpdx(n);
    let dy = dpdy(n);
    let spread = 0.25 * (dot(dx, dx) + dot(dy, dy));
    let alpha = perceptual * perceptual;
    let widened = saturate(alpha * alpha + min(2.0 * spread, 0.18));
    return sqrt(sqrt(widened));
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    var surface = pbr_input_from_standard_material(in, is_front);
    let p = in.world_position.xyz;
    let v = surface.V;
    let distance_m = length(view.world_position - p);
    let face = normalize(in.world_normal);
    let level = smoothstep(0.7, 0.95, face.y);
    let shelter = saturate(surface.diffuse_occlusion.r);

    // Broad patches break up the repeat of the sheets.
    let patches = wash(p.xz * 0.43 + p.y * 0.31);
    var albedo = surface.material.base_color.rgb * (0.84 + 0.32 * patches);

    // Rain soaks into the stone, then fills the joints and the low patches.
    let film = masonry.wet * mix(0.45, 1.0, smoothstep(-0.2, 0.7, face.y));
    let low = patches + 0.3 * wash(p.xz * 1.9) + 0.45 * (1.0 - shelter);
    let puddle = masonry.pooling * level * smoothstep(0.62, 0.92, low + 0.35 * (masonry.wet - 0.7))
               * smoothstep(0.0, 0.6, masonry.wet);
    albedo *= 1.0 - masonry.porosity * film * mix(0.36, 0.5, puddle);

    let near = 1.0 - smoothstep(RING_FADE_M.x, RING_FADE_M.y, distance_m);
    let ring = rings(p.xz, globals.time) * (0.22 * near * puddle * masonry.wet);
    let water = normalize(face + vec3<f32>(ring.x, 0.0, ring.y));
    let n = normalize(mix(surface.N, water, 0.93 * puddle));
    var rough = surface.material.perceptual_roughness;
    rough = mix(rough, max(0.2, rough * 0.5), film);
    rough = mix(rough, mix(0.2, 0.08, puddle), puddle);
    rough = steadied(n, max(rough, 0.08));

    surface.N = n;
    surface.material.base_color = vec4<f32>(albedo, 1.0);
    surface.material.perceptual_roughness = rough;
    let metal = surface.material.metallic;
    let body = albedo * (1.0 - metal);
    var lit = apply_pbr_lighting(surface).rgb;
    // Contact shadows take away sunlight only.
    let soft = min(lit, view.exposure * lights.ambient_color.rgb * body * surface.diffuse_occlusion);
    lit = (soft + (lit - soft) * touching(p, lights.directional_lights[0].direction_to_light)) * EXPOSURE_MATCH;

    let f0 = mix(mix(vec3<f32>(0.035), vec3<f32>(WET_F0), puddle), albedo, metal);
    let sky_light = hour();
    let fill = mix(GROUND_FILL, SKY_FILL, 0.5 + 0.5 * n.y);
    lit += body * fill * sky_light * surface.diffuse_occlusion;

    // The street mirrors the open sky. Houses hide it near the horizon.
    let ray = reflect(-v, n);
    let facing = max(dot(n, v), 0.02);
    let open = mix(0.25, 1.0, smoothstep(0.03, 0.5, ray.y)) * smoothstep(-0.25, 0.05, ray.y);
    let mirror = heavens(normalize(vec3<f32>(ray.x, max(ray.y, 0.0), ray.z)), rough);
    lit += mirror * sky_light * EnvBRDFApprox(f0, F_AB(rough, facing))
         * (open * mix(shelter, 1.0, 0.7 * puddle));

    // Lamps glow whatever the sun does, so they come after the grade.
    lit = graded(lit, distance_m, masonry.air);
    let lamps = lamplight(in.position.xy, p, n, v, f0, rough * rough);
    lit += lamps.pool * (body * 1.5 + 0.02) * mix(1.0, shelter, 0.6) + lamps.gleam * mix(shelter, 1.0, puddle);
    return vec4<f32>(haze(lit, distance_m, masonry.air), 1.0);
}
