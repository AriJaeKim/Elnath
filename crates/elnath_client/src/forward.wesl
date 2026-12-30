import bevy_pbr::render::{
    clustered_forward as clusters,
    mesh_view_bindings::clustered_lights,
    forward_io::VertexOutput,
    mesh_view_bindings::{view, lights, globals, fog},
    shadows::fetch_directional_shadow,
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    pbr_lighting::{D_GGX, V_SmithGGXCorrelated, F_Schlick_vec},
};
@if(SCREEN_SPACE_AMBIENT_OCCLUSION)
import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
@if(CONTACT_SHADOWS && DEPTH_PREPASS)
import bevy_pbr::{ssr::raymarch, render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture}, render::view_transformations::position_world_to_ndc};

struct Paint {
    color: vec4<f32>,
    surface: u32,
    wet: f32,
    air: Air,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> paint: Paint;

@group(constants::MATERIAL_BIND_GROUP) @binding(1) var sheet: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;

struct Water {
    color: vec3<f32>,
    // Tilt of the surface from its ripples.
    tilt: vec2<f32>,
}

fn water(p: vec2<f32>, depth: f32, time: f32, shadow: f32) -> Water {
    let tide = textureSample(sheet, brush, p * 0.37 + vec2<f32>(time * 0.045,-time * 0.065)).rgb;
    let tilt = tide.rg * 2.0 - 1.0;
    let wave = wash(p * vec2<f32>(2.8,10.0) + tilt + vec2<f32>(time * 0.4,time * 0.8));
    let swell = sin(p.x * 4.2 + p.y * 11.0 - time * 1.7 + 4.0 * wave);
    let shoal = depth + 0.036 * swell + tilt.y * 0.053;
    var color = mix(vec3<f32>(0.15,0.25,0.25), vec3<f32>(0.018,0.06,0.09),
                    smoothstep(0.04,0.83,shoal));
    color *= mix(vec3<f32>(0.52,0.62,0.76), vec3<f32>(1.0),shadow);
    let foam = max(1.0 - smoothstep(0.038,0.05,shoal),
                   (1.0 - smoothstep(0.009,0.017,abs(shoal - 0.117))) * step(0.35,wave));
    color = mix(color, vec3<f32>(0.46,0.52,0.54), max(0.7 * foam, tide.b * 0.4));
    return Water(color, 0.05 * tilt + vec2<f32>(0.0, 0.035 * swell));
}

fn meadow_field(p: vec2<f32>) -> f32 {
    return wash(p * 0.32) + 0.26 * wash(p * 5.0);
}

// Share of the pixel inside gold flecks. `dx` and `dy` are the screen derivatives
// of `p`. Four quarter-offset samples keep small flecks steady on a slow pan.
fn gold_cover(p: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> f32 {
    let a = 0.25 * (dx + dy);
    let b = 0.25 * (dx - dy);
    let field = vec4<f32>(meadow_field(p + a), meadow_field(p - a),
                          meadow_field(p + b), meadow_field(p - b));
    return dot(step(vec4<f32>(0.83), field), vec4<f32>(0.25));
}

fn cel(base: vec3<f32>, surface: u32, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
       sun: vec3<f32>, shadow: f32, card: vec2<f32>, soft: f32,
       ground_dx: vec2<f32>, ground_dy: vec2<f32>) -> vec3<f32> {
    // Project vertical faces along their dominant axis, keeping a common
    // scale across adjacent pieces.
    let wall = vec2<f32>(select(p.x,p.z,abs(n.x)>abs(n.z)), -p.y);
    var uv = select(wall,p.xz,abs(n.y)>0.68) * 0.41;
    if surface == LEAVES {
        uv = card;
    }
    let stroke = textureSample(sheet,brush,uv);
    if surface == LEAVES && stroke.a < LEAF_CUT {
        discard;
    }
    var pigment = base * stroke.rgb * PIGMENT_GAIN;
    var diffuse = dot(n,sun);
    if surface == LEAVES {
        diffuse += leaf_light(stroke.g);
    } else if surface == MEADOW {
        let meadow = meadow_field(p.xz);
        pigment *= 0.83 + 0.24 * smoothstep(0.42,0.64,meadow);
        pigment += vec3<f32>(0.06,0.05,0.0) * gold_cover(p.xz, ground_dx, ground_dy);
    }
    return tone(pigment, diffuse, n, v, shadow, soft);
}

// Matches OVERCAST_HAZE in atmosphere.rs, so the full haze strength gives the
// overcast share of the sky back.
const OVERCAST_HAZE = 0.05;

// Shadow-hiding opposition surge: looking down the sun's rays, rough leaves and
// blades hide their own shadows. Hapke's 1 / (1 + tan(g / 2) / h) over the phase
// angle g, windowed to nothing at 60 degrees. Returns the share of extra light,
// at most the surface's gain. Mirrored by a test in paint.rs.
const SURGE_WIDTH = 0.08;
const MEADOW_SURGE = 0.12;
const LEAF_SURGE = 0.08;

fn opposition(surface: u32, n: vec3<f32>, v: vec3<f32>, sun: vec3<f32>,
              sun_rgb: vec3<f32>, shadow: f32) -> f32 {
    if surface != MEADOW && surface != LEAVES {
        return 0.0;
    }
    let along = clamp(dot(v, sun), -1.0, 1.0);
    let half_tan = sqrt(max((1.0 - along) / max(1.0 + along, 1e-4), 0.0));
    let surge = smoothstep(0.5, 0.9, along) / (1.0 + half_tan / SURGE_WIDTH);
    let lit = saturate(shadow) * smoothstep(0.0, 0.2, dot(n, sun)) * daylight(sun_rgb);
    return select(LEAF_SURGE, MEADOW_SURGE, surface == MEADOW) * surge * lit;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.world_position.xyz;
    // Derivatives need uniform control flow, so take them first.
    let ground_dx = dpdx(p.xz);
    let ground_dy = dpdy(p.xz);
    let eye = view.world_position - p;
    let v = normalize(eye);
    let distance_m = length(eye);
    // Neutral at clear midday. Keep shadow detail in the blue hour.
    let tint = hour();
    if paint.surface == SKY {
        let key = lights.directional_lights[0];
        let cloud = saturate((paint.air.veil.y - FULL_HAZE) / OVERCAST_HAZE);
        return vec4<f32>(sky(-v, key.direction_to_light, key.color.rgb, cloud) * tint, 1.0);
    }
    var vertex = vec4<f32>(1.0);
    @if(VERTEX_COLORS)
    vertex = in.color;
    let n = normalize(in.world_normal);
    let sun = lights.directional_lights[0].direction_to_light;
    var shadow = 1.0;
    if (lights.directional_lights[0].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        let view_z = (view.view_from_world * in.world_position).z;
        shadow = fetch_directional_shadow(0u, in.world_position, n, view_z, in.position.xy);
        if shadow > 0.0 && dot(n, sun) > 0.0 {
            shadow *= touching(p, sun);
        }
    }
    let day = mix(vec3<f32>(1.0), tint, 0.85);
    if paint.surface == WATER {
        let pool = water(p.xz, vertex.r, globals.time, shadow);
        let ring_end_m = 16.0;
        var tilt = pool.tilt;
        if paint.wet > 0.0 && distance_m < ring_end_m {
            let near = 1.0 - smoothstep(7.0, ring_end_m, distance_m);
            tilt += rings(p.xz, globals.time) * (0.2 * near * paint.wet);
        }
        let ripple = normalize(vec3<f32>(tilt.x, 1.0, tilt.y));
        let facing = saturate(dot(ripple, v));
        let fresnel = 0.02 + 0.98 * pow(1.0 - facing, 5.0);
        let ray = reflect(-v, ripple);
        let mirror = heavens(normalize(vec3<f32>(ray.x, max(ray.y, 0.02), ray.z)), 0.2) * tint;
        var lit = graded(mix(pool.color * day, mirror, 0.85 * fresnel), distance_m, paint.air);
        let lamps = lamplight(in.position.xy, p, ripple, v, vec3<f32>(0.02), 0.03);
        lit += lamps.pool * (0.03 + pool.color) + lamps.gleam;
        return vec4<f32>(haze(lit, distance_m, paint.air), 1.0);
    }
    var uv = vec2<f32>(0.0);
    @if(VERTEX_UVS_A)
    uv = in.uv;
    let soft = paint.air.veil.z * remote(distance_m);
    let color = cel(paint.color.rgb * vertex.rgb, paint.surface, p, n, v, sun, shadow, uv, soft,
                    ground_dx, ground_dy);
    let surge = opposition(paint.surface, n, v, sun, lights.directional_lights[0].color.rgb,
                           shadow);
    var lit = color * day * (1.0 + surge);
    // Ambient occlusion grounds rocks, tufts and house walls in the meadow.
    @if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let cell = vec2<i32>(in.position.xy - view.viewport.xy);
        let open = textureLoad(screen_space_ambient_occlusion_texture, cell, 0i).r;
        lit *= mix(0.35, 1.0, open);
    }
    // Lamps glow whatever the sun does, so they come after the grade.
    lit = graded(lit, distance_m, paint.air);
    lit += lantern(in.position.xy, p, n) * (0.06 + color);
    @if(VISIBILITY_RANGE_DITHER) {
        if faded(in.position.xy, in.visibility_range_dither) {
            discard;
        }
    }
    return vec4<f32>(haze(lit, distance_m, paint.air), 1.0);
}
