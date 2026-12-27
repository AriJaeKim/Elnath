import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::{fog, view},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};
@if(VERTEX_UVS_B && VERTEX_OUTPUT_INSTANCE_INDEX && !MESHLET_MESH_MATERIAL_PASS)
import bevy_pbr::render::mesh_functions::{get_tag, get_world_from_local};

struct Room {
    near_m: f32,
    fade_end_m: f32,
    fresnel_f0: f32,
    feather: f32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> room: Room;

// Match the world and water sky at the current hour. The lamp stays warm.
const NOON_FOG = vec3<f32>(0.54, 0.79, 1.0);
const HAZE_CHROMA = 0.5;

fn slate(color: vec3<f32>) -> vec3<f32> {
    let grey = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    return mix(vec3<f32>(grey), color, HAZE_CHROMA);
}

fn hour() -> vec3<f32> {
    return slate(fog.base_color.rgb) / slate(NOON_FOG);
}

// Signed distance to a strip, softened on both edges in room coordinates.
fn strip(x: f32, centre: f32, half_width: f32) -> f32 {
    return 1.0 - smoothstep(-room.feather, room.feather, abs(x - centre) - half_width);
}

// One continuous field on the box, including where two exit faces meet.
fn interior(q: vec3<f32>) -> f32 {
    let u = q.x;
    let v = q.y;
    let rear = 1.0 - smoothstep(0.0, 0.18, q.z);
    let lamp = q - vec3<f32>(0.55, 0.59, 0.12);
    let l = 1.0 / (1.0 + 12.0 * dot(lamp, lamp));
    let w = 1.0 - smoothstep(0.32, 0.36, v);
    let r = strip(v, 0.35, 0.016);
    let folds = 0.82 + 0.18 * cos(144.0 * u);
    let c = rear * strip(abs(u - 0.5), 0.39, 0.07) * strip(v, 0.58, 0.38) * folds;
    let s = rear * strip(u, 0.32, 0.14) * strip(v, 0.48, 0.017);
    let b = rear * strip(u, 0.31, 0.102) * strip(v, 0.56, 0.064)
        * (0.74 + 0.26 * cos(228.0 * u));
    return (0.72 + 0.24 * l) * (1.0 - 0.32 * w) * (1.0 - 0.35 * r)
        * (1.0 - 0.68 * c) * (1.0 - 0.72 * s) * (1.0 - 0.52 * b);
}

fn through_glass(paper: vec3<f32>, p: vec3<f32>, ray: vec3<f32>, normal: vec3<f32>,
                 span: vec2<f32>, tag: u32) -> vec3<f32> {
    let mm = vec2<u32>(tag & 0xffffu, tag >> 16u);
    let ray_m = length(ray);
    if any(mm == vec2<u32>(0u)) || span.y <= span.x || ray_m < 1e-6 {
        return paper;
    }
    let half_m = vec2<f32>(mm) * 0.0005;
    let lo = vec3<f32>(-half_m.x, span.x, -half_m.y);
    // Separate the 0.26 m and 2.40 m floors well away from quantisation noise.
    // Only the upper storey encloses the projecting oriel (facade::pane_span).
    let hi = vec3<f32>(half_m.x, span.y, half_m.y + select(0.0, 0.45, span.x > 1.0));
    let d = ray / ray_m;
    let speed = abs(d);
    let travel = select(p - lo, hi - p, d > vec3<f32>(0.0));
    let times = select(travel / max(speed, vec3<f32>(1e-6)), vec3<f32>(10000.0),
                       speed < vec3<f32>(1e-6));
    let hit = p + min(times.x, min(times.y, times.z)) * d;
    let q = clamp((hit - lo) / (hi - lo), vec3<f32>(0.0), vec3<f32>(1.0));
    let n = clamp(abs(dot(normal, d)), 0.0, 1.0);
    let f = room.fresnel_f0 + (1.0 - room.fresnel_f0) * pow(1.0 - n, 5.0);
    let sky = vec3<f32>(0.21, 0.34, 0.52) * (0.7 + 0.3 * reflect(d, normal).y) * hour();
    return mix(paper * interior(q), sky, f);
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    let surface = pbr_input_from_standard_material(in, is_front);
    let paper = apply_pbr_lighting(surface);
    var lit = paper;
    @if(VERTEX_UVS_B && VERTEX_OUTPUT_INSTANCE_INDEX && !MESHLET_MESH_MATERIAL_PASS) {
        let base = get_world_from_local(in.instance_index)[3].xyz;
        let eye = view.world_position;
        let weight = 1.0 - smoothstep(room.near_m, room.fade_end_m, distance(eye, base));
        let tag = get_tag(in.instance_index);
        if weight > 0.0 && tag != 0u && in.uv_b.y > in.uv_b.x {
            let p = in.world_position.xyz;
            let glass = through_glass(paper.rgb, p - base, p - eye, surface.N, in.uv_b, tag);
            lit = vec4<f32>(mix(paper.rgb, glass, weight), paper.a);
        }
    }
    return main_pass_post_lighting_processing(surface, lit);
}
