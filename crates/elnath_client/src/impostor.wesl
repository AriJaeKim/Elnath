import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_functions::get_world_from_local,
    mesh_view_bindings::{view, lights, fog},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    shadows::fetch_directional_shadow,
    view_transformations::position_world_to_clip,
};

// Matches GRID and SPECIES in impostor.rs.
const GRID = 8.0;
const SPECIES = 2.0;
// Matches TREE_FADE_M in horizon.rs. Bevy fades the real tree over the same metres.
const TREE_FADE_M = 4.0;

// Per species: centre height and radius in metres at scale 1.
struct Volumes {
    bounds: array<vec4<f32>, 2>,
    air: Air,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> volumes: Volumes;
// Premultiplied pigment and coverage.
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var sheet: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;
// Premultiplied tree-space normal and leaf value.
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var normals: texture_2d<f32>;

struct Card {
    @builtin(position) clip: vec4<f32>,
    @location(0) point: vec3<f32>,
    // Tree space, in units of the bounding radius from its centre.
    @location(1) at: vec3<f32>,
    @location(2) @interpolate(flat) eye: vec3<f32>,
    @location(3) @interpolate(flat) yaw: f32,
    @location(4) @interpolate(flat) species: f32,
    // -16 (absent) to 0 (whole), as in fade.wgsl.
    @location(5) @interpolate(flat) fade: i32,
}

// The same rotation as Quat::from_rotation_y.
fn turn(p: vec3<f32>, angle: f32) -> vec3<f32> {
    let c = cos(angle);
    let s = sin(angle);
    return vec3<f32>(c * p.x + s * p.z, p.y, c * p.z - s * p.x);
}

fn right_of(d: vec3<f32>) -> vec3<f32> {
    return safe_normalize(vec3<f32>(d.z, 0.0, -d.x), vec3<f32>(1.0, 0.0, 0.0));
}

@vertex
fn vertex(input: Vertex) -> Card {
    let v = decompress_vertex(input, input.instance_index);
    let pivot = (get_world_from_local(input.instance_index) * vec4<f32>(v.position, 1.0)).xyz;
    let scale = v.uv_b.x;
    let bounds = volumes.bounds[u32(v.color.x)];
    let radius = max(bounds.y * scale, 1e-4);
    let centre = pivot + vec3<f32>(0.0, bounds.x * scale, 0.0);
    var card: Card;
    card.yaw = v.uv_b.y;
    card.species = v.color.x;
    card.eye = turn(view.world_position - centre, -card.yaw) / radius;
    let d = safe_normalize(card.eye, vec3<f32>(0.0, 0.0, 1.0));
    let right = right_of(d);
    card.at = right * v.uv.x + cross(d, right) * v.uv.y;
    card.point = centre + turn(card.at, card.yaw) * radius;
    card.clip = position_world_to_clip(card.point);
    // A real tree stands here until v.color.y metres, and hands over just before.
    card.fade = 0;
    if v.color.y > 0.0 {
        let along = (distance(view.lod_view_world_position, pivot) - v.color.y) / TREE_FADE_M + 1.0;
        card.fade = clamp(i32(round(along * f32(FADE_LEVELS))), 0, FADE_LEVELS) - FADE_LEVELS;
    }
    // Nothing of the card shows yet. Move it out of the clip volume.
    if card.fade <= -FADE_LEVELS {
        card.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return card;
}

// Where the view ray meets this frame's plane through the tree centre.
fn frame_uv(frame: vec2<f32>, species: f32, eye: vec3<f32>, ray: vec3<f32>) -> vec2<f32> {
    let e = frame / (GRID - 1.0) * 2.0 - 1.0;
    let xz = vec2<f32>(e.x + e.y, e.x - e.y) * 0.5;
    let d = safe_normalize(
        vec3<f32>(xz.x, 1.0 - abs(xz.x) - abs(xz.y), xz.y),
        vec3<f32>(0.0, 1.0, 0.0),
    );
    let denom = dot(ray, d);
    let safe_denom = select(denom, select(-1e-5, 1e-5, denom >= 0.0), abs(denom) < 1e-5);
    let hit = eye - ray * (dot(eye, d) / safe_denom);
    let right = right_of(d);
    let card = vec2<f32>(dot(hit, right), -dot(hit, cross(d, right))) * 0.5 + 0.5;
    // Frames have clear borders, so an edge clamp never smears a leaf.
    return (vec2<f32>(species * GRID, 0.0) + frame + clamp(card, vec2<f32>(0.0), vec2<f32>(1.0)))
        / vec2<f32>(GRID * SPECIES, GRID);
}

@fragment
fn fragment(in: Card) -> @location(0) vec4<f32> {
    // Nothing was baked from below. Eyes under the tree's centre use the horizon frames.
    let d = vec3<f32>(in.eye.x, max(in.eye.y, 0.0), in.eye.z);
    let flat_d = d / max(abs(d.x) + abs(d.y) + abs(d.z), 0.00001);
    let grid = (vec2<f32>(flat_d.x + flat_d.z, flat_d.x - flat_d.z) * 0.5 + 0.5) * (GRID - 1.0);
    let base = clamp(floor(grid), vec2<f32>(0.0), vec2<f32>(GRID - 2.0));
    let f = saturate(grid - base);
    // The corner cell's diagonal and whichever side of it the eye is on.
    let side = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), f.x > f.y);
    let weights = vec3<f32>(1.0 - max(f.x, f.y), abs(f.x - f.y), min(f.x, f.y));

    let ray = in.at - in.eye;
    let uv0 = frame_uv(base, in.species, in.eye, ray);
    let uv1 = frame_uv(base + side, in.species, in.eye, ray);
    let uv2 = frame_uv(base + 1.0, in.species, in.eye, ray);
    let a = textureSample(sheet, brush, uv0);
    let b = textureSample(sheet, brush, uv1);
    let c = textureSample(sheet, brush, uv2);
    let paint = a * weights.x + b * weights.y + c * weights.z;

    var uv = uv0;
    var cover = a.a;
    if weights.y > max(weights.x, weights.z) {
        uv = uv1;
        cover = b.a;
    } else if weights.z > weights.x {
        uv = uv2;
        cover = c.a;
    }
    // Capture screen-space derivatives in uniform control flow so the normal
    // fetch can run only on surviving fragments after the alpha discard.
    let uv_dx = dpdx(uv);
    let uv_dy = dpdy(uv);
    if paint.a < LEAF_CUT || faded(in.clip.xy, in.fade) {
        discard;
    }
    let nearest = textureSampleGrad(normals, brush, uv, uv_dx, uv_dy);

    let eye = view.world_position - in.point;
    let v = safe_normalize(eye, vec3<f32>(0.0, 0.0, 1.0));
    let distance_m = length(eye);
    let bent = nearest.rgb * 2.0 - 1.0;
    // Blended coverage can reach past the nearest frame, where the premultiplied
    // normal is short. Ease toward the camera there; a hard switch flickers.
    let trust = smoothstep(0.02, 0.2, length(bent));
    let baked = safe_normalize(turn(bent, in.yaw), v);
    let n = safe_normalize(mix(v, baked, trust), v);
    let sun = lights.directional_lights[0].direction_to_light;
    var shadow = 1.0;
    if (lights.directional_lights[0].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        let world = vec4<f32>(in.point, 1.0);
        shadow = fetch_directional_shadow(0u, world, n, (view.view_from_world * world).z, in.clip.xy);
    }
    let diffuse = dot(n, sun) + leaf_light(saturate(nearest.a / max(cover, 0.05)));
    let soft = volumes.air.veil.z * remote(distance_m);
    let color = tone(paint.rgb / max(paint.a, 1e-5) * PIGMENT_GAIN, diffuse, n, v, shadow, soft);
    let lit = graded(color * mix(vec3<f32>(1.0), hour(), 0.85), distance_m, volumes.air);
    return vec4<f32>(haze(lit, distance_m, volumes.air), 1.0);
}
