import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_view_bindings::{view, lights, fog, globals},
    skinning::skin_model,
    view_transformations::position_world_to_clip,
};

struct Silk {
    color: vec4<f32>,
    shade: vec4<f32>,
    highlight: vec4<f32>,
    torso: vec4<f32>,
    limbs: vec2<f32>,
    kind: u32,
    blink_offset_s: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> silk: Silk;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var paint: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var sweep: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var field_sampler: sampler;

const FACE: u32 = 1u;
const HAIR: u32 = 2u;
const IRIS: u32 = 3u;
const HULL: u32 = 4u;
const JEWEL: u32 = 5u;
const LASH: u32 = 6u;
const SCLERA: u32 = 7u;
const LEATHER: u32 = 8u;
const SKIN: u32 = 9u;

struct Surface {
    @builtin(position) clip: vec4<f32>,
    @location(0) point: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) right: vec3<f32>,
    @location(4) up: vec3<f32>,
}

@vertex
fn vertex(input: Vertex) -> Surface {
    let v = decompress_vertex(input, input.instance_index);
    // The fixture uses rigid weights and translation-only inverse binds.
    // Face vertices follow the head, irises their individual gaze bones.
    let pose = skin_model(v.joint_indices, v.joint_weights, input.instance_index);
    var rest = v.position;
    if silk.kind == LASH || silk.kind == SCLERA || silk.kind == IRIS {
        // Pose in bind space, before the head and eye rotations diverge.
        // A short close and slower opening, staggered across the village.
        let phase = (globals.time + silk.blink_offset_s) % 4.7 - 2.3;
        let blink = smoothstep(-0.074, 0.0, phase) * (1.0 - smoothstep(0.022, 0.155, phase));
        let arc = (abs(rest.x) - 0.046) / 0.031;
        let line = 1.505 + 0.006 * arc * arc;
        rest.y = mix(rest.y, line, blink * select(1.0, 0.84, silk.kind == LASH));
        if silk.kind == IRIS {
            rest.z -= blink * 0.009;
        }
    }
    // Deform the painted surface and its outline together in Aster bind space.
    // Keep the portrait, hair and gaze untouched. Joint indices follow generate_traveler.py.
    let joint = v.joint_indices.x;
    if joint <= 3u {
        let hip = 1.0 - smoothstep(0.83, 1.0, rest.y);
        let waist = 1.0 - smoothstep(0.0, 0.16, abs(rest.y - 0.99));
        let chest = 1.0 - smoothstep(0.0, 0.15, abs(rest.y - 1.18));
        let shoulder = 1.0 - smoothstep(0.0, 0.1, abs(rest.y - 1.26));
        rest.x *= 1.0 + dot(silk.torso.xyz, vec3<f32>(shoulder, hip, waist)) * 0.09;
        rest.z *= 1.0 + chest * silk.torso.w * 0.13 + silk.limbs.y * (waist + hip) * 0.08;
    } else if (joint >= 6u && joint <= 8u) || (joint >= 13u && joint <= 15u) {
        rest.y += (rest.y - 1.26) * silk.limbs.x * 0.12;
        rest.z *= 1.0 + silk.limbs.x * 0.12;
    } else if (joint >= 9u && joint <= 10u) || (joint >= 16u && joint <= 17u) {
        rest.x += (rest.x - sign(rest.x) * 0.083) * silk.limbs.x * 0.1;
        rest.z *= 1.0 + silk.limbs.x * 0.1;
    }
    let p = (pose * vec4<f32>(rest, 1.0)).xyz;
    let n = normalize((pose * vec4<f32>(v.normal, 0.0)).xyz);
    var clip = position_world_to_clip(p);
    if silk.kind == HULL {
        // Invert the perspective scale for ~1.6 pixels at 1080p. Bound
        // extrusion in metres so distant accessories never balloon.
        let width = clamp(0.003 * clip.w / view.clip_from_view[1].y, 0.0005, 0.014);
        clip = position_world_to_clip(p + n * width);
    }
    return Surface(clip, p, n, v.uv, normalize(pose[0].xyz), normalize(pose[1].xyz));
}

fn face_light(uv: vec2<f32>, light: vec3<f32>) -> f32 {
    let masks = textureSample(sweep, field_sampler, uv).rg;
    let field = mix(masks.r, masks.g, smoothstep(-0.06, 0.06, light.x));
    // Project onto the head plane, fading to overhead fill at the pole.
    let horizontal = length(light.xz);
    let facing = light.z / max(horizontal, 0.001);
    let d = field - 0.5 + facing * 0.65;
    let edge = max(0.026, fwidth(d));
    return mix(smoothstep(-0.4, 0.4, light.y), smoothstep(-edge, edge, d),
               smoothstep(0.0, 0.25, horizontal));
}

fn hair_ring(n: vec3<f32>, up: vec3<f32>, half_vector: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {
    // Shift the strand tangent along the normal. Break the Kajiya-Kay
    // highlight at painted lock boundaries instead of a continuous band.
    let tangent = up - n * dot(n, up);
    let grain = sin(uv.x * 50.265 + 0.8 * sin(uv.y * 13.0));
    let strand = normalize(tangent + n * (0.12 + 0.046 * grain));
    let t = dot(strand, half_vector);
    let lobe = pow(max(0.0, 1.0 - t * t), 65.0);
    let band = smoothstep(0.15, 0.26, uv.y) * (1.0 - smoothstep(0.52, 0.66, uv.y));
    let shine = 0.36 * smoothstep(0.25, 0.4, lobe) + 0.64 * smoothstep(0.68, 0.81, lobe);
    return silk.highlight.rgb * shine * band * (0.65 + 0.35 * grain);
}

@fragment
fn fragment(in: Surface) -> @location(0) vec4<f32> {
    if silk.kind == HULL {
        return vec4<f32>(0.026, 0.012, 0.054, 1.0);
    }
    let n = normalize(in.normal);
    let eye = normalize(view.world_position - in.point);
    let sun = lights.directional_lights[0].direction_to_light;
    let local = transpose(mat3x3<f32>(in.right, in.up, cross(in.right, in.up)));
    let gaze = local * eye;
    let halfway = normalize(eye + sun);
    var uv = in.uv;
    if silk.kind == IRIS {
        let depth = max(0.0, 1.0 - 4.0 * dot(uv - 0.5, uv - 0.5));
        uv += depth * vec2<f32>(gaze.x, -gaze.y) * 0.075 / max(gaze.z, 0.5);
    }
    var base = silk.color.rgb * textureSample(paint, brush, uv).rgb;
    var key = smoothstep(0.05, 0.13, dot(n, sun));
    var accent = vec3<f32>(0.0);
    var shade = vec3<f32>(0.54, 0.48, 0.75);
    if silk.kind == FACE {
        key = face_light(uv, local * sun);
        shade = silk.shade.rgb;
        base *= vec3<f32>(1.04, 1.08, 1.16);
    } else if silk.kind == SKIN {
        shade = silk.shade.rgb;
    } else if silk.kind == SCLERA {
        key = 1.0;
        base *= mix(vec3<f32>(1.08, 1.19, 1.46), vec3<f32>(0.69, 0.67, 0.92), smoothstep(0.68, 0.75, uv.y));
    } else if silk.kind == LEATHER {
        let sheen = smoothstep(0.84, 0.9, dot(n, halfway));
        accent = vec3<f32>(0.075, 0.06, 0.115) * sheen;
    } else if silk.kind == JEWEL {
        let gloss = smoothstep(0.93, 0.97, dot(n, halfway));
        accent = vec3<f32>(2.4, 2.1, 1.5) * gloss + 0.21 * base;
    } else if silk.kind == HAIR {
        shade = silk.shade.rgb;
        base *= mix(vec3<f32>(1.0), vec3<f32>(1.9, 1.14, 1.65), smoothstep(0.61, 1.0, uv.y));
        accent = hair_ring(n, in.up, halfway, uv);
    } else if silk.kind == IRIS {
        let glint = local * halfway;
        let spot = distance(in.uv, vec2<f32>(0.5) + vec2<f32>(glint.x, -glint.y) * 0.39);
        accent = 3.0 * silk.highlight.rgb * (1.0 - smoothstep(0.052, 0.088, spot));
        key = 1.0;
    }
    let edge = pow(1.0 - saturate(dot(n, eye)), 3.8);
    let rim = mix(vec3<f32>(0.15, 0.22, 0.48), vec3<f32>(0.95, 0.51, 0.27), key);
    let tint = fog.base_color.rgb / vec3<f32>(0.54, 0.79, 1.0);
    let color = base * mix(shade, vec3<f32>(1.25, 1.17, 1.13), key) + accent + rim * edge * 0.48;
    return vec4<f32>(color * mix(vec3<f32>(1.0), tint, 0.62), 1.0);
}
