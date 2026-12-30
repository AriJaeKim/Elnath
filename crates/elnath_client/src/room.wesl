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

// Widens the trim's soft edges with view distance, in room coordinates.
const TRIM_SOFT_PER_M = 0.001;
const TRIM_MAX_SOFT = 0.03;

fn band(x: f32, centre: f32, half_width: f32, soft: f32) -> f32 {
    return 1.0 - smoothstep(-soft, soft, abs(x - centre) - half_width);
}

// Coverage of the rear-wall mouldings, the floor border and the ceiling ovals.
// Their height ranges never meet, so at most one is above zero.
fn trim(q: vec3<f32>, soft: f32) -> vec3<f32> {
    let u = q.x;
    let v = q.y;
    let rear = 1.0 - smoothstep(0.0, 0.18, q.z);
    // Picture rail, and the shadow under the dado rail.
    let moulding = rear * max(band(v, 0.862, 0.01, soft), band(v, 0.316, 0.008, soft));
    // A parquet border with a pale stringing line inlaid along it.
    let d = min(min(u, 1.0 - u), min(q.z, 1.0 - q.z));
    let parquet = (1.0 - smoothstep(0.0, 0.02, v)) * band(d, 0.09, 0.025, soft)
        * (1.0 - 0.6 * band(d, 0.09, 0.006, soft));
    // Plaster cornice oval and the medallion inside it.
    let oval = length((q.xz - vec2<f32>(0.5)) / vec2<f32>(0.34, 0.26));
    let wide = soft / 0.26;
    let ceiling = smoothstep(0.98, 1.0, v)
        * max(band(oval, 1.0, 0.05, wide), band(oval, 0.3, 0.06, wide));
    return vec3<f32>(moulding, parquet, ceiling);
}

// One continuous field on the box, including where two exit faces meet.
fn interior(q: vec3<f32>, soft: f32) -> f32 {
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
    let t = vec3<f32>(1.0) - vec3<f32>(0.28, 0.3, 0.18) * trim(q, soft);
    return (0.72 + 0.24 * l) * (1.0 - 0.32 * w) * (1.0 - 0.35 * r)
        * (1.0 - 0.68 * c) * (1.0 - 0.72 * s) * (1.0 - 0.52 * b) * t.x * t.y * t.z;
}

// A gilded leaf on one study pane: the right-hand ground-floor window of the house
// that stands at LEAF_HOUSE_M, on the plaza of the first world. Metres, unless noted.
const LEAF_HOUSE_M = vec3<f32>(72.0, 9.297, 52.0);
const LEAF_HOUSE_TOLERANCE_M = 0.005;
// The centre clears the middle glazing bar, the shelf and the curtains.
const LEAF_WINDOW_SHARE = 0.62; // of the half width, see facade::window_x
const LEAF_WINDOW_INSET_M = 1.045;
const LEAF_OFFSET_M = 0.115;
const LEAF_HEIGHT_M = 1.52;
const LEAF_HALF_M = 0.065;
// The softest edge up close, and its growth per metre of view distance.
const LEAF_FEATHER_M = 0.0015;
const LEAF_FEATHER_PER_M = 0.001;
// Leaf metal by the light of the hour. Dimmer than the sky the pane reflects.
const LEAF_GILT = vec3<f32>(0.44, 0.29, 0.11);
const LEAF_FRONT_COS = 0.9;
const LEAF_FIRST_FLOOR_M = 1.0;

// Coverage of the leaf in its own space: x right and y up, in half heights.
// The blade bends right, is fuller on that side and has a bare vein.
fn leaf_shape(a: vec2<f32>, feather: f32) -> f32 {
    if any(abs(a) > vec2<f32>(1.0 + feather)) {
        return 0.0;
    }
    let x = a.x - 0.3 * a.y * a.y;
    let taper = (1.0 - a.y) * (a.y + 0.7);
    let half_width = select(0.42, 0.72, x > 0.0) * taper;
    let blade = 1.0 - smoothstep(-feather, feather, abs(x) - half_width);
    let vein = 1.0 - smoothstep(-feather, feather, max(abs(x) - 0.05, a.y - 0.5));
    let stem = 1.0 - smoothstep(-feather, feather, max(abs(x) - 0.05, abs(a.y + 0.8) - 0.2));
    return max(blade * (1.0 - vein), stem);
}

// The gilder works indoors, facing out, so the artwork is laid down reversed.
fn leaf_mask(base: vec3<f32>, p: vec3<f32>, normal: vec3<f32>, half_width_m: f32, floor_m: f32,
             ray_m: f32) -> f32 {
    if any(abs(base - LEAF_HOUSE_M) > vec3<f32>(LEAF_HOUSE_TOLERANCE_M)) {
        return 0.0;
    }
    if normal.z < LEAF_FRONT_COS || floor_m > LEAF_FIRST_FLOOR_M {
        return 0.0;
    }
    let indoors_right = normalize(cross(normal, vec3<f32>(0.0, 1.0, 0.0)));
    let window_x = min(LEAF_WINDOW_SHARE * half_width_m, half_width_m - LEAF_WINDOW_INSET_M);
    let across = dot(p, indoors_right) + window_x + LEAF_OFFSET_M;
    let art = vec2<f32>(-across, p.y - LEAF_HEIGHT_M) / LEAF_HALF_M;
    let feather_m = max(LEAF_FEATHER_M, LEAF_FEATHER_PER_M * ray_m);
    return leaf_shape(art, feather_m / LEAF_HALF_M);
}

// `p` is relative to `base`, where the house stands in the world.
fn through_glass(paper: vec3<f32>, base: vec3<f32>, p: vec3<f32>, ray: vec3<f32>,
                 normal: vec3<f32>, span: vec2<f32>, tag: u32) -> vec3<f32> {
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
    // The leaf lies on the pane at p. The room behind it follows q.
    let leaf = LEAF_GILT * hour();
    let mask = leaf_mask(base, p, normal, half_m.x, span.x, ray_m);
    let soft = clamp(TRIM_SOFT_PER_M * ray_m, room.feather, TRIM_MAX_SOFT);
    return mix(mix(paper * interior(q, soft), leaf, mask), sky, f);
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
            let glass = through_glass(paper.rgb, base, p - base, p - eye, surface.N, in.uv_b, tag);
            lit = vec4<f32>(mix(paper.rgb, glass, weight), paper.a);
        }
    }
    @if(VISIBILITY_RANGE_DITHER) {
        if faded(in.position.xy, in.visibility_range_dither) {
            discard;
        }
    }
    return main_pass_post_lighting_processing(surface, lit);
}
