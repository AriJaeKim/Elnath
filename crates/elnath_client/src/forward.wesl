import bevy_pbr::render::{
    clustered_forward as clusters,
    mesh_view_bindings::clustered_lights,
    forward_io::VertexOutput,
    mesh_view_bindings::{view, lights, globals, fog},
    shadows::fetch_directional_shadow,
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
};

struct Paint {
    color: vec4<f32>,
    surface: u32,
    wet: f32,
    pattern: u32,
    air: Air,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> paint: Paint;

@group(constants::MATERIAL_BIND_GROUP) @binding(1) var sheet: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.world_position.xyz;
    let eye = view.world_position - p;
    let v = normalize(eye);
    let distance_m = length(eye);
    // Neutral at clear midday. Keep shadow detail in the blue hour.
    let tint = fog.base_color.rgb / vec3<f32>(0.54, 0.79, 1.0);
    if paint.surface == SKY {
        return vec4<f32>(sky(-v) * tint, 1.0);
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
    }
    var uv = vec2<f32>(0.0);
    @if(VERTEX_UVS_A)
    uv = in.uv;
    var color = vec3<f32>(0.0);
    if paint.surface == WATER {
        color = water(p.xz, vertex.r, globals.time, shadow);
    } else {
        var laid = vec4<f32>(0.0);
        if paint.surface == PAVERS && paint.pattern != 0u {
            laid = joints(uv, paint.pattern, distance_m);
        }
        let soft = paint.air.veil.z * remote(distance_m);
        color = cel(paint.color.rgb * vertex.rgb, paint.surface, p, n, v, sun, shadow, uv, laid, soft);
    }
    var lit = color * mix(vec3<f32>(1.0), tint, 0.85);
    if paint.surface == PAVERS && paint.wet > 0.0 {
        let light = lights.directional_lights[0].color.rgb;
        let sunlight = light / max(max(light.r, light.g), max(light.b, 0.001));
        lit = wet_stone(lit, p, n, v, sun, sunlight * shadow, paint.wet);
    }
    // Lamps glow whatever the sun does, so they come after the grade.
    lit = graded(lit, distance_m, paint.air);
    lit += lantern(in.position.xy, p, n) * (0.18 + color);
    return vec4<f32>(haze(lit, distance_m, paint.air), 1.0);
}
