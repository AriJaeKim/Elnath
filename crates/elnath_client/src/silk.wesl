@if(SKINNED)
import bevy_pbr::render::skinning::skin_model;
@if(PREPASS_PIPELINE)
import bevy_pbr::prepass::io::{Vertex as DepthVertex, decompress_vertex as decompress_depth};
@if(PREPASS_PIPELINE && PREPASS_FRAGMENT)
import bevy_pbr::prepass::io::FragmentOutput;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::{
    clustered_forward as clusters,
    mesh_view_bindings::clustered_lights,
    forward_io::{Vertex, decompress_vertex},
    mesh_view_bindings::{view, lights, fog},
    shadows::fetch_directional_shadow,
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    pbr_lighting::{D_GGX, V_SmithGGXCorrelated, F_Schlick_vec, perceptualRoughnessToRoughness},
};
@if(!PREPASS_PIPELINE && SCREEN_SPACE_AMBIENT_OCCLUSION)
import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
@if(!PREPASS_PIPELINE && CONTACT_SHADOWS && DEPTH_PREPASS)
import bevy_pbr::{ssr::raymarch, render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture}, render::view_transformations::position_world_to_ndc};
import bevy_pbr::render::{
    mesh_functions::get_world_from_local,
    mesh_bindings::mesh,
    morph::{layer_count, weight_at, morph_position, morph_normal},
    view_transformations::position_world_to_clip,
};

struct Silk {
    color: vec4<f32>,
    shade: vec4<f32>,
    highlight: vec4<f32>,
    rim_fill: vec3<f32>,
    crease_strength: f32, // 0 off (face/hair/eyes/skin); >0 opt-in fold/crease ink
    rim_key: vec3<f32>,
    crease_threshold: f32, // normal-derivative fold threshold in [0.10, 0.85]
    torso: vec4<f32>,
    limbs: vec2<f32>,
    kind: u32,
    custom: u32,
    has_sweep: u32,
    outline_width_m: f32,
    style: u32,
    wet: f32, // 0 dry, 1 storm. Set only on hair, leather and metal.
    vowels: vec4<f32>, // aa, ih, ou, ee
    expression: vec4<f32>, // oh, blink, happy, relaxed
    fabric: vec4<f32>, // denier, roughness, anisotropy (sheen on cloth and lace), weave cycles per UV
    under: vec4<f32>, // linear skin RGB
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
const CLOTH: u32 = 10u;
const TIGHTS: u32 = 11u;
const SATIN: u32 = 12u;
const LACE: u32 = 13u;
const METAL: u32 = 14u;
const DETAIL: u32 = 15u; // Default shading that takes its sun shadow with the head.
const HYBRID: u32 = 0u;
const ENDFIELD: u32 = 1u;
const ZZZ: u32 = 2u;
// Nonzero custom uses imported morphs. Only bundled Yura has rose-tipped hair.
const CUSTOM_YURA: u32 = 2u;
// Bit flags packed into `Silk.has_sweep` (keeps `Silk` uniform size at 192 B).
const SWEEP_PRESENT: u32 = 1u;
// Set only for authored Yura RGBA face maps (`yura_face_sdf.png`) whose B/A
// channels carry cheek blush and brow/chin/fringe occlusion.
const SWEEP_FACE_AUX_BA: u32 = 2u;
const TAU: f32 = 6.2831853;
const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(v, v);
    return select(fallback, v * inverseSqrt(max(len_sq, 1e-10)), len_sq > 1e-10);
}

// Character tuning per style, in the order Hybrid, Endfield, ZZZ.
const RING_GAIN: vec3<f32> = vec3<f32>(1.45, 0.75, 1.30);
// Half width and edge blur, as the cosine between strand and half vector.
const RING_WIDTH: vec3<f32> = vec3<f32>(0.060, 0.085, 0.050);
const RING_BLUR: vec3<f32> = vec3<f32>(0.035, 0.075, 0.006);
// Sun weight in the half vector. The camera always weighs 1.
const RING_FOLLOW: vec3<f32> = vec3<f32>(0.55, 0.85, 0.35);
const SCATTER_GAIN: vec3<f32> = vec3<f32>(1.0, 1.3, 0.75);
// Half width of the warm band on limbs, in N.L.
const SCATTER_WIDTH: vec3<f32> = vec3<f32>(0.22, 0.30, 0.09);
const RIM_GAIN: vec3<f32> = vec3<f32>(0.72, 0.50, 1.0);
const RIM_SPREAD: vec3<f32> = vec3<f32>(1.0, 1.25, 0.60);
// Shadow-side edge darkening in daylight. ZZZ already has ink.
const EDGE_SHADE: vec3<f32> = vec3<f32>(0.30, 0.36, 0.14);
// Screen-space AO and contact shadow strength per style: Hybrid, Endfield, ZZZ.
const AO_GAIN: vec3<f32> = vec3<f32>(0.90, 1.00, 0.55);
const CONTACT_GAIN: vec3<f32> = vec3<f32>(0.85, 1.00, 0.45);
// Warm bias on skin and face AO so creases stay peachy instead of muddy gray.
const SKIN_AO_BIAS: vec3<f32> = vec3<f32>(0.75, 1.05, 1.15);
// yura_face_sdf.png B: bilateral cheek blush & nose-tip warmth (gated by SWEEP_FACE_AUX_BA).
const FACE_BLUSH_TINT: vec3<f32> = vec3<f32>(1.04, 0.91, 0.90);
const FACE_BLUSH_STRENGTH: f32 = 0.24;
const FACE_BLUSH_SCATTER: f32 = 0.22;
// yura_face_sdf.png A: bilateral brow/chin/fringe occlusion mask (gated by SWEEP_FACE_AUX_BA).
const FACE_MAP_AO_WEIGHT: f32 = 0.24;
// Screen-space contact shadow fade range in metres; past far bound features are sub-pixel.
const CONTACT_SHADOW_NEAR_M: f32 = 16.0;
const CONTACT_SHADOW_FAR_M: f32 = 24.0;
// Blood tints the terminator: light added, then a hue shift near constant luminance.
const SCATTER_ADD: vec3<f32> = vec3<f32>(0.16, 0.036, 0.012);
const SCATTER_TINT: vec3<f32> = vec3<f32>(1.12, 0.96, 0.90);
// How far each hair lobe leans off the strand. The surface lobe rises toward the
// crown. The lobe that passed through the strand leaves on the other side.
const RING_TILT: f32 = 0.25;
const SHEEN_TILT: f32 = -0.12;
const RING_TINT: vec3<f32> = vec3<f32>(1.0, 0.92, 0.76);
// Share of the ring and sheen each style keeps on the crown. Hybrid trades the rest
// for a share of the strand lobes, capped at every pixel by what it gave up there.
const RING_KEEP: vec3<f32> = vec3<f32>(0.75, 1.0, 1.0);
const HYBRID_STRAND_SHARE: f32 = 0.25;
// Alignment with the bone axis over which the UV strand direction takes over.
const STRAND_ALIGN: vec2<f32> = vec2<f32>(0.10, 0.45);
// Change of u or v per pixel below which its direction is interpolation noise.
const STRAND_SLOPE: vec2<f32> = vec2<f32>(1e-6, 8e-6);
// Sine between the screen gradients of u and v below which the UVs are singular.
const STRAND_SINE: vec2<f32> = vec2<f32>(0.01, 0.05);
// Smallest UV area per pixel worth dividing by: the lower slopes times the lower sine.
const STRAND_AREA: f32 = 1e-14;
// How far v may leave 0..1 before a hair sheet counts as tiled.
const ROOT_UNIT_SLACK: f32 = 0.05;
// Head-local rise of the normal over which the ring fades in without a root.
const CROWN_ENVELOPE: vec2<f32> = vec2<f32>(0.20, 0.65);
// Brightest channel of the hair highlight in cast shade and in open sun.
const HAIR_LIMIT: vec2<f32> = vec2<f32>(0.10, 1.10);
// Skin shade: slate where no sun reaches, rose next to the terminator.
const SHADE_DEEP: vec3<f32> = vec3<f32>(0.93, 0.985, 1.06);
const SHADE_WARM: vec3<f32> = vec3<f32>(1.06, 0.975, 0.96);
// Most squared GGX alpha that a curved pixel may add.
const SPREAD_LIMIT: f32 = 0.18;
// Widest pixel, in units of a cosine, that a Hybrid edge averages over.
const FOOTPRINT_LIMIT: f32 = 1.0;
// Variance of a box one unit wide.
const BOX_VARIANCE: f32 = 0.083333333;
// Perceptual roughnesses straddle the former 0.52 skin response.
const SKIN_SHEEN_ROUGHNESS: f32 = 0.58;
const SKIN_GLOSS_ROUGHNESS: f32 = 0.44;
const SKIN_GLOSS_WEIGHT: f32 = 0.30;
const SUN_SPECULAR_LIMIT: f32 = 1.4;
const LAMP_SPECULAR_LIMIT: f32 = 1.2;
// Radius of a lace eyelet, in cells of the net, and the share of the net it opens.
const EYELET_RADIUS: f32 = 0.30;
const EYELET_OPEN: f32 = 0.28274334;
// Clean-room derivative-smoothed surface crease/contour lines (Hybrid, Endfield, ZZZ).
const CREASE_STYLE_GAIN: vec3<f32> = vec3<f32>(0.65, 0.45, 1.00);
// Fade crease lines past mid-range so distant figures stay clean.
const CREASE_NEAR_M: f32 = 6.0;
const CREASE_FAR_M: f32 = 14.0;
// Contour half-blur limits, in N.V.
const CREASE_AA_MIN: f32 = 0.015;
const CREASE_AA_MAX: f32 = 0.14;
const CREASE_FOLD_BAND: f32 = 0.24;
const CREASE_MAX_DARKEN: f32 = 0.55;
// Inverted-hull silhouette pixel budget (crisp 1-3 px across distances).
const HULL_PX_MIN: f32 = 1.0;
const HULL_PX_NEAR: f32 = 2.2;
const HULL_PX_FAR: f32 = 1.05;
const HULL_PX_MAX: f32 = 3.0;
const HULL_NEAR_M: f32 = 0.65;
const HULL_FAR_M: f32 = 9.0;
const HULL_MAX_WIDTH_M: f32 = 0.022;
// Cosine between the baked miter and its normal below which the miter fades.
// A cube corner sits at 0.58, well clear of it.
const HULL_MITER_FADE: f32 = 0.25;

// The color pass keeps only what the depth prepass drew, so both must reach the
// same depth to the last bit. Keep `@invariant` on both structs.
@if(!PREPASS_PIPELINE)
struct Surface {
    @invariant @builtin(position) clip: vec4<f32>,
    @location(0) point: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) right: vec3<f32>,
    @location(4) up: vec3<f32>,
}

@if(PREPASS_PIPELINE)
struct DepthSurface {
    @invariant @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    @location(1) unclipped_depth: f32,
}

// Blink and body sizing in bind space, shared by the color, prepass and shadow
// passes. Joint indices follow generate_traveler.py. A mesh without joints is
// cloth the CPU has already posed, and passes NO_JOINT.
const NO_JOINT: u32 = 0xffffffffu;
fn fit(position: vec3<f32>, joint: u32) -> vec3<f32> {
    var rest = position;
    if silk.custom == 0u && (silk.kind == LASH || silk.kind == SCLERA || silk.kind == IRIS) {
        // Pose in bind space, before the head and eye rotations diverge.
        let blink = saturate(silk.expression.y + dot(silk.expression.zw, vec2<f32>(0.26, 0.18)));
        let arc = (abs(rest.x) - 0.046) / 0.031;
        let line = 1.505 + 0.006 * arc * arc;
        rest.y = mix(rest.y, line, blink * select(1.0, 0.84, silk.kind == LASH));
        if silk.kind == IRIS {
            rest.z -= blink * 0.009;
        }
    }
    // Deform the painted surface and its outline together.
    // Keep the portrait, hair and gaze untouched.
    if joint <= 3u {
        let hip = 1.0 - smoothstep(0.83, 1.0, rest.y);
        let waist = 1.0 - smoothstep(0.0, 0.16, abs(rest.y - 0.99));
        let chest = 1.0 - smoothstep(0.0, 0.15, abs(rest.y - 1.18));
        let shoulder = 1.0 - smoothstep(0.0, 0.1, abs(rest.y - 1.26));
        rest.x *= 1.0 + dot(silk.torso.xyz, vec3<f32>(shoulder, hip, waist)) * 0.09;
        rest.z *= 1.0 + chest * silk.torso.w * 0.13 + silk.limbs.y * (waist + hip) * 0.08;
    } else if (joint >= 6u && joint <= 8u) || (joint >= 13u && joint <= 15u)
            || (joint >= 23u && joint <= 52u) {
        rest.y += (rest.y - 1.26) * silk.limbs.x * 0.12;
        rest.z *= 1.0 + silk.limbs.x * 0.12;
    } else if (joint >= 9u && joint <= 10u) || (joint >= 16u && joint <= 17u) {
        rest.x += (rest.x - sign(rest.x) * 0.083) * silk.limbs.x * 0.1;
        rest.z *= 1.0 + silk.limbs.x * 0.1;
    }
    return rest;
}

@if(REGIONAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var<storage, read> rows: array<vec4<f32>>;
@if(REGIONAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(6) var<storage, read> cages: array<vec4<f32>>;
@if(REGIONAL_QA && !PREPASS_PIPELINE)
@group(constants::MATERIAL_BIND_GROUP) @binding(7) var<storage, read_write> probes: array<atomic<u32>>;

@if(REGIONAL)
fn displacement(id: u32) -> vec3<f32> {
    let row = rows[id*3u];
    var delta = vec3<f32>(0.0);
    for (var j = u32(row.x); j < u32(row.y); j += 2u) {
        let w = rows[j];
        let k = 1u + 4u*u32(w.x);
        let pressure = cages[37u+u32(w.x)];
        let support = rows[j+1u].x;
        delta += w.y * support * pressure.xyz;
        delta += w.y * (1.0 - abs(support)*pressure.w) * mix(mix(cages[k].xyz, cages[k+1u].xyz, w.z),
                           mix(cages[k+2u].xyz, cages[k+3u].xyz, w.z), w.w);
    }
    return delta;
}

@if(REGIONAL)
fn deformed_normal(id: u32, pose: mat4x4<f32>, normal: vec3<f32>, delta: vec3<f32>) -> vec3<f32> {
    let m = mat3x3<f32>(pose[0].xyz, pose[1].xyz, pose[2].xyz);
    let cofactor = mat3x3<f32>(cross(m[1],m[2]), cross(m[2],m[0]), cross(m[0],m[1]));
    var fallback = cofactor * normal * sign(determinant(m));
    if dot(fallback,fallback) < 1e-14 { fallback = normal; }
    let row = rows[id*3u];
    let a = rows[id*3u+1u].xyz;
    let b = rows[id*3u+2u].xyz;
    let t = m*(a-normal*dot(a,normal)) + displacement(u32(row.z))-delta;
    let s = m*(b-normal*dot(b,normal)) + displacement(u32(row.w))-delta;
    let n = cross(t,s);
    if dot(n,n) < 1e-18 { return safe_normalize(fallback, vec3<f32>(0.0, 1.0, 0.0)); }
    return safe_normalize(select(n,-n,dot(n,fallback)<0.0), vec3<f32>(0.0, 1.0, 0.0));
}

// Secondary motion of the nine soft-tissue regions. soft_tissue.rs bakes one
// weight per region into the mesh once and writes one offset per region and tick.
@if(SOFT_TISSUE)
@group(constants::MATERIAL_BIND_GROUP) @binding(8) var<storage, read> soft: array<vec4<f32>, 9>;
@if(SOFT_TISSUE)
struct SoftWeights {
    @location(8) a: vec4<f32>,
    @location(9) b: vec4<f32>,
    @location(10) c: vec2<f32>, // The second lane pads the attribute.
}
// Bind-space shift of the vertex being drawn, set by every entry point.
@if(SOFT_TISSUE)
var<private> soft_shift: vec3<f32>;
@if(SOFT_TISSUE)
fn soften(w: SoftWeights) -> vec3<f32> {
    return w.a.x*soft[0].xyz + w.a.y*soft[1].xyz + w.a.z*soft[2].xyz + w.a.w*soft[3].xyz
        + w.b.x*soft[4].xyz + w.b.y*soft[5].xyz + w.b.z*soft[6].xyz + w.b.w*soft[7].xyz
        + w.c.x*soft[8].xyz;
}

// Deduplicated outward smooth normal baked once onto the shared mesh (hullOf pattern)
// so UV seams and hard edges push outward cleanly without cracking silhouettes.
@if(HULL_NORMALS)
struct HullNormal {
    @location(11) normal: vec3<f32>,
}
@if(HULL_NORMALS && !PREPASS_PIPELINE)
var<private> hull_push_normal: vec3<f32>;

// Repeats `surface` up to the clip position. Keep both in the same order.
@if(PREPASS_PIPELINE)
fn depth(input: DepthVertex, vertex_id: u32) -> DepthSurface {
    var out: DepthSurface;
    if silk.kind == HULL {
        // An outline is drawn around the body, never as part of its depth.
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        return out;
    }
    var v = decompress_depth(input, input.instance_index);
    let id = vertex_id - mesh[input.instance_index].first_vertex_index;
    @if(MORPH_TARGETS) {
        let descriptor = mesh[input.instance_index].morph_descriptor_index;
        let count = layer_count(descriptor);
        for (var i = 0u; i < count; i++) {
            let weight = weight_at(i, descriptor);
            if weight != 0.0 {
                v.position += weight * morph_position(id, i, descriptor);
                @if(NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS)
                v.normal += weight * morph_normal(id, i, descriptor);
            }
        }
    }
    @if(SKINNED)
    let pose = skin_model(v.joint_indices, v.joint_weights, input.instance_index);
    @else
    let pose = get_world_from_local(input.instance_index);
    @if(SKINNED)
    let joint = v.joint_indices.x;
    @else
    let joint = NO_JOINT;
    @if(SOFT_TISSUE)
    v.position += soft_shift;
    let rest = fit(v.position, joint);
    var p = (pose * vec4<f32>(rest, 1.0)).xyz;
    @if(REGIONAL)
    let delta = displacement(id);
    @if(REGIONAL)
    p += delta;
    @if(NORMAL_PREPASS_OR_DEFERRED_PREPASS && VERTEX_NORMALS) {
        out.normal = safe_normalize((pose * vec4<f32>(v.normal, 0.0)).xyz, vec3<f32>(0.0, 1.0, 0.0));
        @if(REGIONAL)
        out.normal = deformed_normal(id, pose, safe_normalize(v.normal, vec3<f32>(0.0, 1.0, 0.0)), delta);
    }
    out.position = position_world_to_clip(p);
    @if(UNCLIPPED_DEPTH_ORTHO_EMULATION) {
        out.unclipped_depth = out.position.z;
        out.position.z = min(out.position.z, 1.0);
    }
    return out;
}

// Open cloth sheets are seen from both sides.
fn two_sided() -> bool {
    return silk.kind == CLOTH || silk.kind == TIGHTS || silk.kind == SATIN || silk.kind == LACE;
}

@if(PREPASS_PIPELINE && PREPASS_FRAGMENT)
@fragment
fn fragment(in: DepthSurface, @builtin(front_facing) front: bool) -> FragmentOutput {
    var out: FragmentOutput;
    @if(NORMAL_PREPASS) {
        let n = safe_normalize(select(in.normal, -in.normal, two_sided() && !front), vec3<f32>(0.0, 1.0, 0.0));
        out.normal = vec4<f32>(n * 0.5 + 0.5, 1.0);
    }
    @if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
    return out;
}

@if(PREPASS_PIPELINE && MORPH_TARGETS)
@vertex fn vertex(input: DepthVertex, @if(SOFT_TISSUE) weights: SoftWeights, @if(HULL_NORMALS) hull: HullNormal) -> DepthSurface {
    @if(SOFT_TISSUE)
    soft_shift = soften(weights);
    return depth(input,input.index);
}
@elif(PREPASS_PIPELINE)
@vertex fn vertex(input: DepthVertex, @builtin(vertex_index) id: u32, @if(SOFT_TISSUE) weights: SoftWeights, @if(HULL_NORMALS) hull: HullNormal) -> DepthSurface {
    @if(SOFT_TISSUE)
    soft_shift = soften(weights);
    return depth(input,id);
}
@elif(MORPH_TARGETS)
@vertex fn vertex(input: Vertex, @if(SOFT_TISSUE) weights: SoftWeights, @if(HULL_NORMALS) hull: HullNormal) -> Surface {
    @if(SOFT_TISSUE)
    soft_shift = soften(weights);
    @if(HULL_NORMALS)
    hull_push_normal = hull.normal;
    return surface(input,input.index);
}
@else
@vertex fn vertex(input: Vertex, @builtin(vertex_index) id: u32, @if(SOFT_TISSUE) weights: SoftWeights, @if(HULL_NORMALS) hull: HullNormal) -> Surface {
    @if(SOFT_TISSUE)
    soft_shift = soften(weights);
    @if(HULL_NORMALS)
    hull_push_normal = hull.normal;
    return surface(input,id);
}

@if(!PREPASS_PIPELINE)
fn hull_push_width(clip_w: f32, viewport_h: f32, proj_y: f32, vertex_alpha: f32) -> f32 {
    // Taper to ~1 px at plaza distance while staying strictly within 1-3 px and
    // clamping world-space thickness so distant fingers and hair tips stay crisp.
    let depth = max(clip_w, 0.0);
    let pixels = clamp(
        mix(HULL_PX_NEAR, HULL_PX_FAR, smoothstep(HULL_NEAR_M, HULL_FAR_M, depth)),
        HULL_PX_MIN,
        HULL_PX_MAX,
    );
    let denom = max(viewport_h * abs(proj_y), 1e-4);
    var width = min(2.0 * pixels * depth / denom, HULL_MAX_WIDTH_M);
    if silk.custom != 0u {
        let outline_m = max(silk.outline_width_m, 0.0);
        @if(VERTEX_COLORS) {
            // A masked 0.55 mm stroke gets the full silhouette budget.
            // Only the authored alpha tapers it at the jaw and digits.
            width *= saturate(outline_m / 0.00055) * saturate(vertex_alpha);
        }
        @else {
            width *= outline_m / (outline_m + 0.00045);
        }
    }
    return clamp(width, 0.0, HULL_MAX_WIDTH_M);
}

// Transport the baked rest-pose smooth hull normal along the deformation from
// `rest_n` to the morphed/regionally deformed normal `deformed_n`, fading back
// to `deformed_n` past 60 deg so animated silhouettes stay aligned with the mesh.
@if(HULL_NORMALS && !PREPASS_PIPELINE)
fn hull_push_direction(rest_n: vec3<f32>, deformed_n: vec3<f32>, posed_hull: vec3<f32>) -> vec3<f32> {
    let rest_len = length(rest_n);
    let def_len = length(deformed_n);
    if def_len <= 1e-6 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    let n = deformed_n / def_len;
    let hull_len = length(posed_hull);
    if rest_len <= 1e-6 || hull_len <= 1e-6 {
        return n;
    }
    let a = rest_n / rest_len;
    let hull_n = posed_hull / hull_len;
    // Ease out as the baked miter turns away from its own normal, so a blend
    // that wavers around a right angle cannot snap the outline.
    let agreement = smoothstep(0.0, HULL_MITER_FADE, dot(hull_n, a));
    let c = clamp(dot(a, n), -1.0, 1.0);
    let keep = smoothstep(0.0, 0.5, c) * agreement;
    if keep <= 0.0 {
        return n;
    }
    let v = cross(a, n);
    let rotated = hull_n * c + cross(v, hull_n) + v * (dot(v, hull_n) / max(1.0 + c, 1e-5));
    let blended = mix(n, rotated, keep);
    let out_len = length(blended);
    return select(n, blended / out_len, out_len > 1e-6 && dot(blended, n) > 0.0);
}

@if(!PREPASS_PIPELINE)
fn surface(input: Vertex, vertex_id: u32) -> Surface {
    var v = decompress_vertex(input, input.instance_index);
    @if(HULL_NORMALS)
    let rest_local_normal = v.normal;
    // Follow Bevy's skinned mesh path for both the surface and its hull.
    @if(MORPH_TARGETS) {
        let descriptor = mesh[input.instance_index].morph_descriptor_index;
        let index = v.index - mesh[input.instance_index].first_vertex_index;
        let count = layer_count(descriptor);
        for (var i = 0u; i < count; i++) {
            let weight = weight_at(i, descriptor);
            if weight != 0.0 {
                v.position += weight * morph_position(index, i, descriptor);
                v.normal += weight * morph_normal(index, i, descriptor);
            }
        }
    }
    // The fixture uses rigid weights and translation-only inverse binds.
    // Face vertices follow the head, irises their individual gaze bones.
    @if(SKINNED)
    let pose = skin_model(v.joint_indices, v.joint_weights, input.instance_index);
    @else
    let pose = get_world_from_local(input.instance_index);
    @if(SKINNED)
    let joint = v.joint_indices.x;
    @else
    let joint = NO_JOINT;
    @if(SOFT_TISSUE)
    v.position += soft_shift;
    let rest = fit(v.position, joint);
    var p = (pose * vec4<f32>(rest, 1.0)).xyz;
    var n = safe_normalize((pose * vec4<f32>(v.normal, 0.0)).xyz, vec3<f32>(0.0, 1.0, 0.0));
    @if(REGIONAL) {
        let id = vertex_id - mesh[input.instance_index].first_vertex_index;
        let delta = displacement(id);
        let before = p;
        p += delta;
        n = deformed_normal(id, pose, safe_normalize(v.normal, vec3<f32>(0.0, 1.0, 0.0)), delta);
        @if(REGIONAL_QA) {
            var mask = u32(rows[id*3u+1u].w);
            while mask != 0u {
                let base = 10u*firstTrailingBit(mask);
                mask &= mask - 1u;
                atomicStore(&probes[base],u32(cages[0].x));
                for (var j = 0u; j < 3u; j++) {
                    atomicStore(&probes[base+1u+j],bitcast<u32>(p[j]));
                    atomicStore(&probes[base+4u+j],bitcast<u32>(n[j]));
                    atomicStore(&probes[base+7u+j],bitcast<u32>(before[j]));
                }
            }
        }
    }
    var clip = position_world_to_clip(p);
    if silk.kind == HULL {
        var push_n = n;
        @if(HULL_NORMALS) {
            let rest_n = (pose * vec4<f32>(rest_local_normal, 0.0)).xyz;
            let posed_hull = (pose * vec4<f32>(hull_push_normal, 0.0)).xyz;
            push_n = hull_push_direction(rest_n, n, posed_hull);
        }
        let n_len = length(push_n);
        push_n = select(vec3<f32>(0.0, 1.0, 0.0), push_n / n_len, n_len > 1e-6);
        @if(VERTEX_COLORS)
        let alpha = v.color.a;
        @else
        let alpha = 1.0;
        let width = hull_push_width(clip.w, view.viewport.w, view.clip_from_view[1].y, alpha);
        clip = position_world_to_clip(p + push_n * width);
    }
    @if(VERTEX_UVS_A)
    let uv = v.uv;
    @else
    let uv = vec2<f32>(0.5);
    return Surface(
        clip,
        p,
        n,
        uv,
        safe_normalize(pose[0].xyz, vec3<f32>(1.0, 0.0, 0.0)),
        safe_normalize(pose[1].xyz, vec3<f32>(0.0, 1.0, 0.0)),
    );
}

// Return diffuse coverage and a separate thin scattering band. Fill and
// fringe occlusion should never tint an entire shadow with the edge color.
fn face_light(uv: vec2<f32>, light: vec3<f32>, normal: vec3<f32>, masks: vec2<f32>) -> vec2<f32> {
    let field = mix(masks.r, masks.g, smoothstep(-0.06, 0.06, light.x));
    // Project onto the head plane, fading to overhead fill at the pole.
    let horizontal = length(light.xz);
    let facing = light.z / max(horizontal, 0.001);
    // Imported faces paint the split directly in their own UV layout.
    // Neither the nose coordinates nor the fringe mask below are portable.
    if silk.custom != 0u {
        let jaw = smoothstep(0.32, 0.84, -normal.y) * saturate(light.y + 0.32);
        // At full front, split at 0.42 so the nose pocket (~0.38) stays dark.
        // Keep the backlight sweep and let the jaw soften coverage only.
        let d = field - 0.47 + facing * select(0.64, 0.05, facing > 0.0);
        let edge = max(0.015, 0.60 * fwidth(d));
        let side = smoothstep(0.0, 0.25, horizontal);
        let key = mix(custom_face_light(light, normal),
            mix(0.18, 1.0, smoothstep(-edge, edge, d)) * (1.0 - 0.30 * jaw), side);
        return vec2<f32>(key, side * (1.0 - jaw) * (1.0 - smoothstep(0.0, edge + 0.042, abs(d))));
    }
    // Keep the painted split on the cheeks. Let the actual bridge,
    // brow and lip normals cut into it, including under overhead light.
    let jaw = smoothstep(0.70, 0.94, uv.y);
    let longitude = abs(uv.x-0.5);
    let portrait = (1.0 - smoothstep(0.10, 0.17, longitude))
        * smoothstep(0.38, 0.48, uv.y) * (1.0 - smoothstep(0.83, 0.88, uv.y));
    // Keep overhead light from outlining every change of slope on the jaw.
    let nose = (1.0 - smoothstep(0.012, 0.028, longitude))
        * smoothstep(0.54, 0.63, uv.y) * (1.0 - smoothstep(0.74, 0.77, uv.y));
    let relief = max(nose, 0.38 * (1.0 - smoothstep(0.64, 0.81, uv.y)));
    let plane = dot(normal, light);
    let turn = plane - light.z;
    let d = field - 0.47 + facing * 0.64 - jaw * 0.065 * saturate(light.y)
        + portrait * relief * clamp(0.19 * turn, -0.14, 0.14);
    let edge = max(0.012 + 0.017 * jaw, 0.60 * fwidth(d));
    let ramp = smoothstep(-edge, edge, d);
    let bounce = 0.10 + 0.18 * jaw;
    let cheek = mix(bounce, 1.0, ramp);
    let fringe = 1.0 - smoothstep(0.42, 0.55, uv.y);
    let side = smoothstep(0.0, 0.25, horizontal);
    let sweep_key = mix(smoothstep(-0.4, 0.4, light.y), cheek, side);
    let aa = max(0.075, 0.55 * fwidth(plane));
    let shadow = 1.0 - smoothstep(0.08-aa, 0.08+aa, plane);
    let underside = smoothstep(0.36, 0.72, -normal.y);
    let cut = max(0.42 * relief * shadow, (0.16 + 0.70 * nose) * underside * saturate(light.y + 0.4));
    let ridge = nose * smoothstep(0.32, 0.74, plane) * smoothstep(0.0, 0.35, normal.y);
    let key = sweep_key * (1.0 - 0.22 * fringe * saturate(light.y)) * (1.0 - portrait * cut)
        + 0.22 * ridge;
    let band = 1.0 - smoothstep(0.0, edge + 0.042, abs(d));
    return vec2<f32>(key, portrait * max(side * band, relief * shadow * (1.0-shadow) * 2.0));
}

// Without a painted distance field, light the head plane first. Limit
// sculpted relief so a single triangle cannot put a cheek in shadow.
fn custom_face_ramp(light: vec3<f32>, normal: vec3<f32>) -> f32 {
    let plane = 0.72 * light.z + 0.28 * light.y;
    let relief = clamp(dot(normal, light) - plane, -0.45, 0.45);
    return smoothstep(-0.38, 0.36, plane + 0.26 * relief);
}

fn custom_face_light(light: vec3<f32>, normal: vec3<f32>) -> f32 {
    let key = custom_face_ramp(light, normal);
    let jaw = smoothstep(0.32, 0.84, -normal.y) * saturate(light.y + 0.32);
    // Preserve a small underside cut even when frontal light saturates the ramp.
    let underside = smoothstep(0.12, 0.48, -normal.y) * saturate(light.y);
    return mix(0.42, 1.0, key) * (1.0 - 0.30 * jaw - 0.12 * underside);
}

// The head-plane ramp saturates until the sun is almost side-on. Without a
// sweep map, let planes turned from the light (far cheek, side of the nose)
// keep a soft terminator. Undersides already have their own cut above.
fn mapless_face_relief(light: vec3<f32>, normal: vec3<f32>, ramp: f32) -> f32 {
    let turned = 1.0 - smoothstep(-0.30, 0.60, dot(normal, light));
    let underside = smoothstep(0.12, 0.48, -normal.y);
    return 1.0 - 0.22 * ramp * turned * (1.0 - underside);
}

// Position across the angel ring, zero on its crest. Strands follow the bone
// axis, tilted toward the normal so the ring sits on the crown. Locks offset
// it in steps and fine strands fray its edge until they shrink below a pixel.
fn ring_offset(n: vec3<f32>, up: vec3<f32>, h: vec3<f32>, uv: vec2<f32>, tilt: f32) -> f32 {
    let tangent = up - n * dot(n, up);
    let lock = sin(uv.x * 50.265 + 0.8 * sin(uv.y * 13.0));
    let fray = sin(uv.x * 402.12 + 2.0 * lock) * detail_fade(uv, 64.0);
    return dot(safe_normalize(tangent + n * (tilt + 0.05 * lock + 0.022 * fray), n), h);
}

// Metres along a strand from its root, for sheets that run root to tip in v.
fn root_distance_m(point: vec3<f32>, uv: vec2<f32>) -> f32 {
    let a = dpdx(uv);
    let b = dpdy(uv);
    let area = max(abs(a.x * b.y - a.y * b.x), 1e-12);
    return uv.y * length(dpdy(point) * a.x - dpdx(point) * b.x) / area;
}

// dP/dv of the UVs on the surface: `xyz` is its direction and `w` the trust in
// it, both zero where the UVs are singular or not finite. See `strand_tangent`.
fn strand_read(dx: vec3<f32>, dy: vec3<f32>, du: vec2<f32>, dv: vec2<f32>, n: vec3<f32>, bone: vec3<f32>) -> vec4<f32> {
    let det = du.x * dv.y - du.y * dv.x;
    if bitcast<u32>(abs(det)) >= 0x7f800000u || abs(det) < STRAND_AREA {
        return vec4<f32>(0.0);
    }
    let edge = (dy * du.x - dx * du.y) / det;
    let climb = edge - n * dot(n, edge);
    let size = max(abs(climb.x), max(abs(climb.y), abs(climb.z)));
    if any(bitcast<vec3<u32>>(abs(climb)) >= vec3<u32>(0x7f800000u)) || size <= 1e-20 {
        return vec4<f32>(0.0);
    }
    // Scale first so squaring the length cannot underflow or overflow.
    let along = normalize(climb / size);
    let agree = dot(along, bone);
    let steep = min(max(abs(du.x), abs(du.y)), max(abs(dv.x), abs(dv.y)));
    let trust = smoothstep(STRAND_ALIGN.x, STRAND_ALIGN.y, abs(agree))
        * smoothstep(STRAND_SLOPE.x, STRAND_SLOPE.y, steep)
        * smoothstep(STRAND_SINE.x, STRAND_SINE.y, abs(det) / length(du) / length(dv));
    return vec4<f32>(along, trust);
}

// Whether `root_distance_m` can be believed. `x` is 1 where v climbs the head,
// so the root is at the far end of v. `y` is the trust in either direction: it
// falls to zero as strands turn across `bone`, the head-up axis projected on the
// surface, and where the UVs are flat, singular, tiled or not finite. It is zero
// wherever `x` changes, so the two readings never meet in a step.
fn root_sense(dx: vec3<f32>, dy: vec3<f32>, du: vec2<f32>, dv: vec2<f32>, n: vec3<f32>, bone: vec3<f32>, v: f32) -> vec2<f32> {
    let read = strand_read(dx, dy, du, dv, n, bone);
    // A sheet that runs past one tile has no single root. Ease over the pixel.
    let slack = max(ROOT_UNIT_SLACK, min(abs(dv.x) + abs(dv.y), FOOTPRINT_LIMIT));
    let tiled = smoothstep(0.0, slack, max(-v, v - 1.0));
    return vec2<f32>(select(0.0, 1.0, dot(read.xyz, bone) > 0.0), read.w * (1.0 - tiled));
}

fn root_axis(point: vec3<f32>, uv: vec2<f32>, n: vec3<f32>, up: vec3<f32>) -> vec2<f32> {
    let crest_up = safe_normalize(up, vec3<f32>(0.0, 1.0, 0.0));
    // Columns: how u, then v, change along screen x and y.
    let slopes = transpose(mat2x2<f32>(dpdx(uv), dpdy(uv)));
    return root_sense(dpdx(point), dpdy(point), slopes[0], slopes[1], n, crest_up - n * dot(n, crest_up), uv.y);
}

// Integral of smoothstep(0, 1, t). Beyond the ramp the slope stays one.
fn ring_integral(t: f32) -> f32 {
    let u = saturate(t);
    return u * u * u * (1.0 - 0.5 * u) + max(t - 1.0, 0.0);
}

// Box average of 1 - smoothstep(edge0, edge1, abs(offset)). Integrate the
// signed interval so a pixel spanning the crest can leave by the other edge.
fn ring_coverage(edge0: f32, edge1: f32, offset: f32, footprint: f32) -> f32 {
    let inputs = abs(vec4<f32>(edge0, edge1, offset, footprint));
    if any(bitcast<vec4<u32>>(inputs) >= vec4<u32>(0x7f800000u)) {
        return 0.0;
    }
    let x = abs(offset);
    let span = edge1 - edge0;
    let radius = 0.5 * footprint;
    if span <= 0.0 {
        if radius <= 0.0 {
            return select(0.0, 1.0, x < edge0);
        }
        // Hard band. Subtract first so a tiny pixel on the edge stays half lit.
        return saturate(min(2.0 * edge0, (edge0 - x) + radius) / footprint);
    }
    // Avoid subtracting nearly equal primitives. The point limit differs by
    // at most (footprint / span)^2 / 4 since the cubic's curvature is <= 6.
    if footprint <= 0.005 * span {
        return 1.0 - smoothstep(edge0, edge1, x);
    }
    if x + radius <= edge0 {
        return 1.0;
    }
    if radius >= x + edge1 {
        return saturate((edge0 + edge1) / footprint);
    }
    let d = edge1 - x;
    // The falling ramp alone would count everything to its left as lit.
    // The opposite ramp contributes only at the lower endpoint.
    let area = ring_integral((d + radius) / span) - ring_integral((d - radius) / span)
        - ring_integral((radius - x - edge0) / span);
    return saturate(area * (span / footprint));
}

// Width of the pixel in the coordinate `t` of a highlight or lit edge. Hybrid
// averages over it. Zero leaves Endfield and ZZZ with their point samples.
fn hybrid_footprint(t: f32) -> f32 {
    return select(0.0, min(fwidth(t), FOOTPRINT_LIMIT), silk.style == HYBRID);
}

// Box average of smoothstep(edge0, edge1, x). It moves no light: a narrow edge
// dims at its peak by what it spreads to the pixels beside it.
fn box_ramp(edge0: f32, edge1: f32, x: f32, footprint: f32) -> f32 {
    let span = edge1 - edge0;
    // Same point limit as `ring_coverage`.
    if footprint <= 0.005 * span {
        return smoothstep(edge0, edge1, x);
    }
    let t = (x - edge0) / span;
    let radius = 0.5 * footprint / span;
    return saturate((ring_integral(t + radius) - ring_integral(t - radius)) / (2.0 * radius));
}

// Direction of a strand on the surface: dP/dv, the way a point moves root to tip
// while u holds still. `du` and `dv` are the screen derivatives of u and v. Skewed
// UVs need both, since the gradient of v alone leans away from the strand.
// Either sign is a strand; take the one nearer the bone axis. Fade to that axis
// (already projected, so shorter near the pole) as the two turn perpendicular,
// where the sign would flip, and wherever the UVs are flat, singular or not finite.
fn strand_tangent(dx: vec3<f32>, dy: vec3<f32>, du: vec2<f32>, dv: vec2<f32>, n: vec3<f32>, bone: vec3<f32>) -> vec3<f32> {
    let read = strand_read(dx, dy, du, dv, n, bone);
    let along = read.xyz;
    let agree = dot(along, bone);
    let trust = read.w;
    return mix(bone, select(along, -along, agree < 0.0), trust);
}

fn strand_axis(point: vec3<f32>, uv: vec2<f32>, n: vec3<f32>, up: vec3<f32>) -> vec3<f32> {
    let axis = safe_normalize(up, vec3<f32>(0.0, 1.0, 0.0));
    let a = dpdx(uv);
    let b = dpdy(uv);
    let du = vec2<f32>(a.x, b.x);
    let dv = vec2<f32>(a.y, b.y);
    return strand_tangent(dpdx(point), dpdy(point), du, dv, n, axis - n * dot(n, axis));
}

// Two hair lobes after Marschner. A crisp white-gold ring slides with the camera
// and, less, with the sun. A wider one below it takes the hair's own color from
// passing through the strands. Its locks shift separately from the ring's.
// Hybrid gives part of the crest to Kajiya-Kay lobes that run along `strand`.
fn hair_ring(n: vec3<f32>, up: vec3<f32>, strand: vec3<f32>, eye: vec3<f32>, sun: vec3<f32>, uv: vec2<f32>, base: vec3<f32>, spread: f32, rooting: vec2<f32>, tail_m: f32, head_m: f32, painted: f32) -> vec3<f32> {
    let style = min(silk.style, ZZZ);
    // Backlight would drag the ring over the crown, so let it go there.
    let follow = RING_FOLLOW[style] * saturate(0.5 + 0.5 * dot(eye, sun));
    let h = safe_normalize(eye + follow * sun, eye);
    let t = ring_offset(n, up, h, uv, RING_TILT);
    // Water sharpens the authored edge. Pixel coverage is independent of it.
    let blur = RING_BLUR[style] * (1.0 - 0.3 * silk.wet);
    let width = RING_WIDTH[style];
    let core = ring_coverage(width - blur, width + blur, t, fwidth(t));
    let halo = ring_coverage(width, 0.20 + width, t, hybrid_footprint(t));
    let through = ring_offset(n, up, h, uv + vec2<f32>(0.037, 0.0), SHEEN_TILT);
    let inner = ring_coverage(0.0, 0.36, through, hybrid_footprint(through));
    // The painted sheet dims the ring between locks and holds a fainter crest
    // where the moving ring slips off it. Hair without a sheet skips the sweep
    // lookup; if imported, a head-local crown envelope bounds its ring below.
    let sheet = silk.has_sweep != 0u;
    var locks = 1.0;
    var crest = 0.0;
    if sheet {
        locks = mix(0.45, 1.0, smoothstep(0.01, 0.30, painted));
        crest = smoothstep(0.10, 0.72, painted);
    }
    // Keep the ring off the silhouette, where the rim takes over, and let it
    // sink on the side away from the sun.
    let seen = smoothstep(0.10, 0.50, dot(n, eye)) * smoothstep(0.0, 0.35, dot(n, h));
    let lit = mix(0.70, 1.0, smoothstep(-0.35, 0.45, dot(n, sun)));
    let tone = silk.highlight.rgb;
    let glint = mix(tone, max(tone.r, max(tone.g, tone.b)) * RING_TINT, 0.7);
    // Long hair hangs straight, so the band would cover the whole back. Keep it
    // on the crown and leave the lengths to the tinted sheen.
    // `head_m` is measured from v = 0 and `tail_m` from v = 1.
    // Only imported custom hair (1) may move its root. Bundled Yura (CUSTOM_YURA)
    // keeps the v = 0 root on every triangle, reversed ones included.
    let imported = silk.custom == 1u;
    let root_m = select(head_m, tail_m, imported && rooting.x > 0.5);
    var rooted = select(1.0, 1.0 - smoothstep(0.12, 0.28, root_m), sheet && silk.custom != 0u);
    // Imported hair without a sheet, or where its v cannot be read, keeps the ring
    // to the top of the head by orientation alone. Bundled hair is left as it was.
    let rise = dot(n, up);
    let envelope = box_ramp(CROWN_ENVELOPE.x, CROWN_ENVELOPE.y, rise, min(fwidth(rise), FOOTPRINT_LIMIT));
    let trust = select(0.0, rooting.y, sheet);
    rooted = select(rooted, mix(envelope, rooted, trust), imported);
    let crown = mix(0.12, 1.0, smoothstep(-0.02, 0.20, dot(n, up)) * rooted);
    let keep = RING_KEEP[style];
    let band = 1.70 * glint * core + tone * (0.20 * halo + crest * (0.40 + 0.35 * core));
    let shine = crown * (keep * band) + 0.30 * (1.0 - crown * (1.0 - keep)) * base * inner;
    let ring = RING_GAIN[style] * (1.0 + 0.25 * silk.wet) * shine * locks * seen * lit;
    if style != HYBRID {
        return ring;
    }
    // The strands share the ring's half vector, crown, root fade and wetness. A high
    // camera and sun slide the ring off the pole while the lobes stay, so spend only
    // what the ring gave up at this pixel. No view can then outshine the ring alone.
    let strands = HYBRID_STRAND_SHARE * strand_specular(n, strand, h, uv, base, spread, painted);
    let given = RING_GAIN[style] * (1.0 - keep) * (band + 0.30 * base * inner) * locks;
    return ring + (1.0 + 0.25 * silk.wet) * crown * seen * lit * min(strands, given);
}

// Periods of a procedural detail that one pixel covers. A weave is a product of
// sines, so it also repeats along u + v and u - v. When skewed UVs run together
// those turn faster than either axis: up to |du| + |dv| per pixel.
fn detail_footprint(uv: vec2<f32>, cycles: f32) -> f32 {
    let across = abs(dpdx(uv));
    let down = abs(dpdy(uv));
    let threads = across + down;
    let diagonal = max(across.x + across.y, down.x + down.y);
    return max(max(threads.x, threads.y), diagonal) * cycles;
}

// Fade procedural detail out before its period reaches two pixels.
fn detail_fade(uv: vec2<f32>, cycles: f32) -> f32 {
    return 1.0 - smoothstep(0.25, 0.5, detail_footprint(uv, cycles));
}

// Satin floats vary along U alone. Fade them by that axis, so a surface seen at
// a grazing angle along V keeps them.
fn float_fade(u: f32, cycles: f32) -> f32 {
    let footprint = (abs(dpdx(u)) + abs(dpdy(u))) * cycles;
    return 1.0 - smoothstep(0.25, 0.5, footprint);
}

// The fade of whatever relief this fabric draws.
fn relief_fade(uv: vec2<f32>, cycles: f32) -> f32 {
    if silk.kind == SATIN {
        return float_fade(uv.x, cycles);
    }
    return detail_fade(uv, cycles);
}

// Squared GGX alpha held by the threads, grain or brush strokes of a fabric.
fn relief_variance(kind: u32) -> f32 {
    switch kind {
        case CLOTH, LACE: { return 0.020; }
        case TIGHTS: { return 0.008; }
        case SATIN: { return 0.0015; }
        case LEATHER: { return 0.010; }
        case METAL: { return 0.002; }
        default: { return 0.0; }
    }
}

// Leather grain wanders. Every other weave runs straight along the UVs.
fn grain_uv(uv: vec2<f32>) -> vec2<f32> {
    if silk.kind == LEATHER {
        return uv + 0.004 * sin(uv.yx * 71.0);
    }
    return uv;
}

// Detail too fine to draw still scatters light. Hand its slopes to the highlight
// as it fades, so leather and metal soften with distance instead of sparkling.
fn unresolved_relief(uv: vec2<f32>) -> f32 {
    if silk.fabric.w <= 0.0 {
        return 0.0;
    }
    return relief_variance(silk.kind) * (1.0 - relief_fade(uv, silk.fabric.w));
}

// Signed knit or grain relief. Zero once it can no longer be resolved.
fn weave(uv: vec2<f32>) -> f32 {
    let cycles = silk.fabric.w;
    let p = uv * cycles * TAU;
    return sin(p.x) * sin(p.y) * detail_fade(uv, cycles);
}

// Squared GGX alpha to add where the normal turns within a pixel, so strands,
// buckles and seams don't sparkle in motion.
fn normal_spread(n: vec3<f32>) -> f32 {
    let dx = dpdx(n);
    let dy = dpdy(n);
    return min(0.5 * (dot(dx, dx) + dot(dy, dy)), SPREAD_LIMIT);
}

// The same widening for a cosine power lobe: the new exponent and its peak.
fn calm(exponent: f32, spread: f32) -> vec2<f32> {
    let safe_exp = max(exponent, 0.0);
    let widen = 1.0 / max(1.0 + safe_exp * max(spread, 0.0), 1e-5);
    return vec2<f32>(safe_exp * widen, sqrt(max(widen, 0.0)));
}

// Spread for a cosine lobe whose own coordinate `t` also moves within the pixel,
// through strand noise or a skewed strand the normal does not show. `gain` is 2 for
// (1 - t * t)^exponent and 1 for the square root of it. Take the larger, since most
// of the change in `t` comes from the normal that `spread` already counts.
fn lobe_spread(spread: f32, t: f32, gain: f32) -> f32 {
    let footprint = hybrid_footprint(t);
    return max(spread, min(gain * BOX_VARIANCE * footprint * footprint, SPREAD_LIMIT));
}

// Kajiya-Kay style band around a strand running up the surface. `tilt` leans
// the strand toward the normal, which slides the band along it.
fn anisotropic_sheen(n: vec3<f32>, up: vec3<f32>, eye: vec3<f32>, halfway: vec3<f32>, tilt: f32, spread: f32) -> f32 {
    let tangent = up - n * dot(n, up);
    // Projected up has no azimuth at either pole. Fade the directional
    // contribution before normalizing so noise cannot flip a full-strength band.
    let projected = length(tangent);
    let coherence = smoothstep(0.0, 0.08, projected);
    let strand = tangent / max(projected, 1e-5) + n * tilt;
    let th = dot(strand, halfway) / max(length(strand), 1e-5);
    // Water smooths the strands as it does the round highlight in `response`.
    let rough = silk.fabric.y * (1.0 - 0.25 * silk.wet);
    let lobe = calm(mix(8.0, 64.0, silk.fabric.z) / max(rough, 0.2), lobe_spread(spread, th, 1.0));
    let band = lobe.y * pow(max(sqrt(max(0.0, 1.0 - th * th)), 0.0), max(lobe.x, 1e-4));
    let schlick = 0.25 + 0.75 * pow(max(1.0 - saturate(dot(eye, halfway)), 0.0), 5.0);
    return coherence * band * schlick * smoothstep(0.0, 0.3, dot(n, halfway));
}

// Staggered round eyelets. Far away this settles to their mean coverage. A soft
// edge `aa` wide opens pi * aa^2 / 5 more of the net, so the radius gives that back
// and the net is equally open at every distance.
fn eyelets(uv: vec2<f32>) -> f32 {
    let cycles = silk.fabric.w;
    var p = uv * cycles;
    p.x += 0.5 * (floor(p.y) % 2.0);
    let radius = length(fract(p) - 0.5);
    let aa = clamp(0.55 * detail_footprint(uv, cycles), 0.01, 0.2);
    let rim = sqrt(max(EYELET_RADIUS * EYELET_RADIUS - 0.2 * aa * aa, 0.0));
    let hole = 1.0 - smoothstep(rim - aa, rim + aa, radius);
    return mix(EYELET_OPEN, hole, detail_fade(uv, cycles));
}

// Kajiya-Kay with a narrow surface lobe and a wide lobe tinted by the hair.
fn strand_specular(n: vec3<f32>, up: vec3<f32>, h: vec3<f32>, uv: vec2<f32>, base: vec3<f32>, spread: f32, painted: f32) -> vec3<f32> {
    let tangent = up - n * dot(n, up);
    let grain = sin(uv.x * 50.265 + 0.8 * sin(uv.y * 13.0));
    let near = dot(safe_normalize(tangent + n * (0.12 + 0.05 * grain), n), h);
    let far = dot(safe_normalize(tangent + n * (0.05 * grain - 0.08), n), h);
    let lobe = calm(70.0, lobe_spread(spread, near, 2.0));
    let wide = calm(14.0, select(0.0, lobe_spread(spread, far, 2.0), silk.style == HYBRID));
    let surface = lobe.y * pow(max(1.0 - near * near, 0.0), max(lobe.x, 1e-4));
    let inner = wide.y * pow(max(1.0 - far * far, 0.0), max(wide.x, 1e-4));
    let mask = 0.35 + 0.65 * painted;
    return (0.55 * silk.highlight.rgb * surface + 0.16 * base * inner) * mask;
}

// Warm band across the terminator, where light that entered lit skin comes
// back out. Zero in full sun and in deep shadow.
fn scatter_band(diffuse: f32) -> f32 {
    let width = SCATTER_WIDTH[min(silk.style, ZZZ)];
    let d = saturate(abs(diffuse - 0.08) / (2.0 * width));
    return (1.0 - d * d) * (1.0 - d * d);
}

// Fresnel rim per surface: gain, first grazing value, falloff and how far
// the surface tints it.
fn rim_response(kind: u32) -> vec4<f32> {
    switch kind {
        case HAIR: { return vec4<f32>(0.78, 0.62, 0.24, 0.30); }
        case FACE: { return vec4<f32>(0.13, 0.58, 0.28, 0.60); }
        // DETAIL is custom lip, teeth, catchlight and hair highlight paint.
        case IRIS, SCLERA, LASH, DETAIL: { return vec4<f32>(0.10, 0.60, 0.26, 0.0); }
        case SKIN: { return vec4<f32>(0.46, 0.60, 0.28, 0.60); }
        case CLOTH: { return vec4<f32>(0.62, 0.56, 0.32, 0.35); }
        case LACE: { return vec4<f32>(0.42, 0.56, 0.32, 0.30); }
        case LEATHER: { return vec4<f32>(0.80, 0.66, 0.20, 0.10); }
        case TIGHTS: { return vec4<f32>(0.58, 0.58, 0.30, 0.30); }
        case SATIN: { return vec4<f32>(0.84, 0.62, 0.24, 0.40); }
        case JEWEL, METAL: { return vec4<f32>(0.95, 0.68, 0.18, 0.60); }
        default: { return vec4<f32>(0.70, 0.60, 0.26, 0.25); }
    }
}

// Screen-space occlusion per surface: (SSAO strength, contact shadow strength).
// Painted eyes stay untouched and anime faces keep high luminance, while cloth,
// hair, leather and metal take crisp crease grounding.
fn occlusion_response(kind: u32) -> vec2<f32> {
    switch kind {
        case FACE: { return vec2<f32>(0.14, 0.0); }
        case IRIS, SCLERA, LASH, DETAIL: { return vec2<f32>(0.0, 0.0); }
        case SKIN: { return vec2<f32>(0.30, 0.35); }
        case HAIR: { return vec2<f32>(0.52, 0.55); }
        case CLOTH: { return vec2<f32>(0.68, 0.75); }
        case LACE: { return vec2<f32>(0.62, 0.70); }
        case LEATHER: { return vec2<f32>(0.64, 0.75); }
        case TIGHTS: { return vec2<f32>(0.52, 0.58); }
        case SATIN: { return vec2<f32>(0.56, 0.64); }
        case JEWEL, METAL: { return vec2<f32>(0.58, 0.70); }
        default: { return vec2<f32>(0.55, 0.60); }
    }
}

// Screen-space ambient occlusion from Bevy's GTAO pass; falls back to 1.0 when disabled.
@if(!PREPASS_PIPELINE)
fn ambient_occlusion(pixel: vec2<f32>) -> f32 {
    var open = 1.0;
    @if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let cell = vec2<i32>(pixel - view.viewport.xy);
        open = saturate(textureLoad(screen_space_ambient_occlusion_texture, cell, 0i).r);
    }
    return open;
}

// Share of the sun that reaches a point past whatever stands right beside it.
// Mirrors `touching` in gleam.wgsl without per-frame jitter shimmer.
@if(!PREPASS_PIPELINE)
fn touching(point: vec3<f32>, sun: vec3<f32>) -> f32 {
    @if(CONTACT_SHADOWS && DEPTH_PREPASS) {
        var march = raymarch::depth_ray_march_new_from_depth(vec2<f32>(textureDimensions(depth_prepass_texture)));
        raymarch::depth_ray_march_from_cs(&march, position_world_to_ndc(point));
        raymarch::depth_ray_march_to_ws(&march, point + sun * contact_shadows_settings.length);
        march.linear_steps = contact_shadows_settings.linear_steps;
        march.depth_thickness_linear_z = contact_shadows_settings.thickness;
        march.march_behind_surfaces = true;
        march.jitter = 0.5;
        let found = raymarch::depth_ray_march_march(&march);
        if found.hit {
            return saturate(2.0 * found.hit_penetration_frac - 1.0);
        }
    }
    return 1.0;
}

struct Response {
    roughness: f32, // perceptual
    metallic: f32,
    fuzz: f32,
}

fn response() -> Response {
    var r = Response(0.74, 0.0, 0.10);
    if silk.kind == FACE || silk.kind == SKIN {
        r = Response(SKIN_SHEEN_ROUGHNESS, 0.0, 0.0);
    } else if silk.kind == JEWEL {
        r = Response(0.26, 0.85, 0.0);
    } else if silk.kind == METAL {
        r = Response(0.30, 1.0, 0.0);
    } else if silk.kind == LEATHER {
        r = Response(0.36, 0.0, 0.0);
    } else if silk.kind == CLOTH || silk.kind == LACE {
        r = Response(0.82, 0.0, silk.fabric.z);
    }
    // Named fabrics carry their own roughness.
    r.roughness = select(r.roughness, silk.fabric.y, silk.fabric.y > 0.0) * (1.0 - 0.25 * silk.wet);
    return r;
}

// Multiple-scattering sheen, Zeltner et al. (SIGGRAPH 2022).
// tizian/ltc-sheen at 92624114a8ffc433389256f79a10332e54ba17f6 (Apache-2.0).
// Polynomial refit of ltc_table_sheen_volume.npy (stretch, shear, directional albedo)
// for roughness 0.60..0.90. First index is the power of v, second of u.
const LTC_C00: vec3<f32> = vec3<f32>(0.648695409, -0.118311338, 0.496951789);
const LTC_C01: vec3<f32> = vec3<f32>(0.123618536, 0.0249970704, -0.29685244);
const LTC_C02: vec3<f32> = vec3<f32>(-0.0385844521, 0.0000837661501, -0.0790393949);
const LTC_C03: vec3<f32> = vec3<f32>(0.0218696576, -0.0164473951, 0.0132147688);
const LTC_C10: vec3<f32> = vec3<f32>(0.137894094, 0.0346323475, 0.0783757493);
const LTC_C11: vec3<f32> = vec3<f32>(-0.0331464149, -0.0335905552, 0.0702283829);
const LTC_C12: vec3<f32> = vec3<f32>(-0.00721950037, -0.000523627969, -0.0142208543);
const LTC_C13: vec3<f32> = vec3<f32>(-0.000521674869, 0.0172593389, -0.0272651147);
const LTC_C20: vec3<f32> = vec3<f32>(-0.00820468552, 0.0237454381, -0.00875263847);
const LTC_C21: vec3<f32> = vec3<f32>(-0.00480318442, 0.0096023269, -0.00978685077);
const LTC_C22: vec3<f32> = vec3<f32>(0.00293663936, -0.00135053694, 0.0196176842);
const LTC_C23: vec3<f32> = vec3<f32>(-0.00659403671, -0.00359028159, 0.0151633443);

// Match only the two dry pile records from silk::fabric, including generated wool.
const PILE_EPSILON: f32 = 0.0001;
fn pile_fabric() -> bool {
    let wool = all(abs(silk.fabric.yz - vec2<f32>(0.90, 0.85)) < vec2<f32>(PILE_EPSILON));
    let velvet = all(abs(silk.fabric.yz - vec2<f32>(0.85, 1.0)) < vec2<f32>(PILE_EPSILON));
    return silk.kind == CLOTH && silk.fabric.w == 0.0 && (wool || velvet);
}

fn sheen_ltc(x: f32, v: f32) -> vec3<f32> {
    let u = 3.2 * x / (x + 0.6) - 1.0;
    let row0 = ((LTC_C03 * u + LTC_C02) * u + LTC_C01) * u + LTC_C00;
    let row1 = ((LTC_C13 * u + LTC_C12) * u + LTC_C11) * u + LTC_C10;
    let row2 = ((LTC_C23 * u + LTC_C22) * u + LTC_C21) * u + LTC_C20;
    let h = (row2 * v + row1) * v + row0;
    let g = min(sqrt(max(1.0 - x, 0.0)), sqrt(31.0) * (1.0 - x));
    return vec3<f32>(clamp(h.x, 0.30, 0.85), clamp(h.y, -0.20, 0.0) * g, saturate(h.z));
}

// Project L onto the view tangent without constructing a frame at normal incidence.
fn sheen_density(ltc: vec3<f32>, x: f32, z: f32, vl: f32) -> f32 {
    let a = ltc.x;
    let b = ltc.y;
    let radius = sqrt(max(1.0 - z * z, 0.0));
    var p = 0.0;
    if x < 1.0 {
        p = clamp((vl - x * z) / sqrt(max(1.0 - x * x, 1e-8)), -radius, radius);
    }
    let s = max(a * a * (1.0 - z * z) + (1.0 + b * b) * z * z + 2.0 * a * b * z * p, 0.04);
    let ratio = a / s;
    return ltc.z * ratio * ratio * (2.0 / TAU);
}

// Charlie sheen (Estevez and Kulla) with Neubelt's visibility term. Loose fibers
// stand off the cloth, so it brightens as the surface turns away.
fn charlie(nh: f32, nv: f32, nl: f32, alpha: f32) -> f32 {
    let power = 1.0 / max(alpha, 0.05);
    let lobe = (2.0 + power) * pow(max(1.0 - nh * nh, 0.0), 0.5 * power) / TAU;
    return lobe / (4.0 * max(nl + nv - nl * nv, 0.10));
}

// Fuzz lit by the sun, wrapped around the terminator, plus a little sky.
fn fuzz(n: vec3<f32>, eye: vec3<f32>, sun: vec3<f32>, halfway: vec3<f32>, roughness: f32, base: vec3<f32>) -> vec3<f32> {
    let nv = saturate(dot(n, eye));
    let nl = saturate((dot(n, sun) + 0.3) / 1.3);
    let lobe = charlie(saturate(dot(n, halfway)), nv, nl, roughness * roughness);
    return (0.9 * lobe * nl + 0.16 * pow(max(1.0 - nv, 0.0), 3.0)) * (0.14 + 0.60 * base);
}

@if(!PREPASS_PIPELINE)
fn widened(perceptual: f32, spread: f32) -> f32 {
    let alpha = perceptualRoughnessToRoughness(perceptual);
    return sqrt(saturate(alpha * alpha + spread));
}

// Bevy's GGX terms for one light, with N.L.
@if(!PREPASS_PIPELINE)
fn ggx(n: vec3<f32>, eye: vec3<f32>, light: vec3<f32>, f0: vec3<f32>, alpha: f32) -> vec3<f32> {
    let sum = eye + light;
    let h = sum / max(length(sum), 1e-4);
    let nl = saturate(dot(n, light));
    let nv = max(dot(n, eye), 0.05);
    let lobe = D_GGX(alpha, saturate(dot(n, h))) * V_SmithGGXCorrelated(alpha, nv, max(nl, 0.001));
    return lobe * nl * F_Schlick_vec(f0, 1.0, saturate(dot(eye, h)));
}

// How far the sun's shoulder follows the crest of the lobe instead of each pixel.
// At 0 it flattens a bright lobe into a disc, which made polished metal look wider
// than leather. At 1 the highlight keeps the shape its roughness gives it.
fn highlight_hold(kind: u32) -> f32 {
    switch kind {
        case LEATHER: { return 0.15; }
        case METAL, JEWEL: { return 0.60; }
        default: { return 0.0; }
    }
}

@if(!PREPASS_PIPELINE)
fn sun_specular(n: vec3<f32>, eye: vec3<f32>, sun: vec3<f32>, f0: vec3<f32>, alpha: f32, spread: f32) -> vec3<f32> {
    var reflection = ggx(n, eye, sun, f0, alpha);
    if silk.kind == FACE || silk.kind == SKIN {
        // Share the sun's energy before the shoulder, with the same pixel footprint on both lobes.
        let gloss = widened(SKIN_GLOSS_ROUGHNESS, spread);
        reflection = mix(reflection, ggx(n, eye, sun, f0, gloss), SKIN_GLOSS_WEIGHT);
    }
    // Match the 1.25 lit diffuse gain below, which has pi folded in.
    let lobe = 3.927 * reflection;
    // A shoulder keeps a flat wet panel from turning into one white patch.
    let limit = SUN_SPECULAR_LIMIT * (0.25 + 0.75 * max(f0, vec3<f32>(0.0)));
    var held = lobe;
    let hold = highlight_hold(silk.kind);
    if hold > 0.0 {
        // The same lobe seen head-on: 3.927 * D * V * F is 0.3125 * f0 / alpha^2.
        let crest = 0.3125 * f0 / max(alpha * alpha, 1e-5);
        held = mix(lobe, max(lobe, crest), hold);
    }
    return limit * lobe / max(limit + held, vec3<f32>(1e-5));
}

// World links lantern.wgsl with gleam.wgsl. Keep the same range predicate
// here for the standalone silk pipeline.
@if(!PREPASS_PIPELINE)
fn lamp_in_range(d2: f32, lamp_color_inv_sq: vec4<f32>) -> bool {
    return d2 * lamp_color_inv_sq.w < 1.0 && any(lamp_color_inv_sq.rgb != vec3<f32>(0.0));
}

@if(!PREPASS_PIPELINE)
fn lamp_specular(pixel: vec2<f32>, point: vec3<f32>, n: vec3<f32>, eye: vec3<f32>, f0: vec3<f32>, alpha: f32) -> vec3<f32> {
    let z = (view.view_from_world * vec4<f32>(point, 1.0)).z;
    let index = clusters::view_fragment_cluster_index(pixel, z, false);
    let span = clusters::unpack_clusterable_object_index_ranges(index);
    let soft = sqrt(saturate(alpha * alpha + 0.01));
    var glow = vec3<f32>(0.0);
    for (var i = span.first_point_light_index_offset; i < span.first_spot_light_index_offset; i++) {
        let lamp = clustered_lights.data[clusters::get_clusterable_object_id(i)];
        let delta = lamp.position_radius.xyz - point;
        let d2 = dot(delta, delta);
        if !lamp_in_range(d2, lamp.color_inverse_square_range) {
            continue;
        }
        let falloff = 1.0 - d2 * lamp.color_inverse_square_range.w;
        let light = delta * inverseSqrt(max(0.001, d2));
        glow += lamp.color_inverse_square_range.rgb * (0.008 * falloff * falloff / (1.6 + d2))
            * 3.1416 * ggx(n, eye, light, f0, soft);
    }
    // One gain for all channels, so a bright amber lamp stays amber.
    let peak = max(glow.r, max(glow.g, glow.b));
    return glow * min(1.0, LAMP_SPECULAR_LIMIT / max(peak, 0.001));
}

// There is no reflection probe, so a bright sky over dark ground stands in for
// the surroundings. Rough surfaces blur it and lose the grazing gain.
fn surroundings(n: vec3<f32>, eye: vec3<f32>, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    let mirror = reflect(-eye, n).y;
    let soft = 0.15 + 0.6 * roughness;
    let sky = mix(0.08, 0.55, box_ramp(-soft, soft, mirror - 0.15, hybrid_footprint(mirror)));
    let grazing = pow(max(1.0 - saturate(dot(n, eye)), 0.0), 5.0);
    return sky * (f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * grazing);
}

// Texel column 220 of the 512px portrait, sampled at its centre: clean skin.
const SKIN_DONOR_U: f32 = 220.5 / 512.0;

// Aster's smile is baked at (256,421) in the 512px portrait. Replace
// just that stroke during speech. Width and aperture vary independently.
fn portrait(base: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {
    let v = silk.vowels;
    let oh = silk.expression.x;
    let mood = dot(silk.expression.zw, vec2<f32>(1.0, 0.48));
    let stroke_blend = smoothstep(0.0, 0.22, dot(v, vec4<f32>(1.0)) + oh + mood);
    if stroke_blend <= 0.0 {
        return base;
    }
    let p = uv * 512.0 - vec2<f32>(256.0, 421.0);
    let width = max(14.0 + dot(v, vec4<f32>(1.0, 2.0, -7.0, 4.0)) - oh * 5.0 + mood * 6.0, 1.0);
    // The box grows with a wide smiling vowel, so its corners are never cut.
    let reach = max(20.0, width + 1.0);
    let region = (1.0 - smoothstep(reach, reach + 5.0, abs(p.x))) * (1.0 - smoothstep(13.0, 18.0, abs(p.y)));
    let height = max(1.35 + dot(v, vec4<f32>(10.0, 3.2, 4.8, 2.4)) + oh * 7.6, 0.5);
    let x = p.x / width;
    let y = (p.y + (3.6 + 8.0 * mood) * x * x) / height;
    let radius = length(vec2<f32>(x, y));
    let aa = clamp(fwidth(radius) * 0.55, 0.06, 0.8);
    // Pixel width in the coordinate that draws the tongue.
    let bed = y - 0.75 * x*x;
    let grain = fwidth(bed);
    let duv_x = vec2<f32>(0.0, dpdx(uv.y));
    let duv_y = vec2<f32>(0.0, dpdy(uv.y));
    if region <= 0.0 {
        return base;
    }
    // Softened by the pixel width, then gone before it can flicker as a lone dot.
    let tongue = smoothstep(0.16 - 0.5 * grain, 0.42 + 0.5 * grain, bed) * smoothstep(2.0, 6.0, height)
        * (1.0 - smoothstep(0.4, 1.0, grain));
    let lip = mix(vec3<f32>(0.19, 0.022, 0.05), vec3<f32>(0.85, 0.18, 0.22), tongue);
    let skin = textureSampleGrad(paint, brush, vec2<f32>(SKIN_DONOR_U, uv.y), duv_x, duv_y).rgb;
    // Only the painted smile and its highlight turn to clean skin. The paint
    // around them stays, so an opening mouth never washes out the face.
    let smile = p.x / 14.0;
    let drop = p.y - (1.0 - 5.0 * smile * smile);
    let erase = (1.0 - smoothstep(16.5, 19.0, abs(p.x)))
        * smoothstep(-4.5, -3.0, drop) * (1.0 - smoothstep(5.0, 6.5, drop));
    let painted = mix(base, skin, erase);
    let mouth = mix(lip, painted, smoothstep(1.0-aa, 1.0+aa, radius));
    return mix(base, mouth, region * stroke_blend);
}

// Recover the directions of increasing U and V from the deformed surface.
// The determinant carries the mirror sign. Collapsed UVs give zero motion.
fn iris_axis(axis: vec3<f32>, n: vec3<f32>, orientation: f32) -> vec3<f32> {
    let tangent = axis - n * dot(n, axis);
    return tangent * (orientation / max(length(tangent), 1e-10));
}

fn iris_frame(point: vec3<f32>, uv: vec2<f32>, n: vec3<f32>) -> mat3x2<f32> {
    let dx = dpdx(point);
    let dy = dpdy(point);
    let a = dpdx(uv);
    let b = dpdy(uv);
    let orientation = sign(a.x * b.y - a.y * b.x);
    let u = iris_axis(dx * b.y - dy * a.y, n, orientation);
    let v = iris_axis(dy * a.x - dx * b.x, n, orientation);
    return transpose(mat2x3<f32>(u, v));
}

// Weytant_V's HDMF convention. Follow the ray into the disc, opposite
// the direction to the viewer. Limit its length smoothly at grazing angles.
fn recessed_uv(uv: vec2<f32>, view_uv: vec2<f32>, facing: f32, green: f32) -> vec2<f32> {
    let depth_scale = 0.16;
    let max_offset = 0.5;
    let boost = mix(1.0, inverseSqrt(facing * facing + 0.25), 0.6);
    let ray = -view_uv * depth_scale * boost;
    let bounded = ray * inverseSqrt(1.0 + dot(ray, ray) / (max_offset * max_offset));
    // Anchor protection at the unshifted rim, even if the second sample
    // lands in a much deeper patch. White is the flat corneal surface.
    let depth = 1.0 - green;
    let protected_ray = bounded * smoothstep(0.0, 0.20, depth);
    // Signed distance to the painted surface at ray depths 0, 1/2 and 1.
    // Interpolate the first crossing. Keep both samples in uniform control flow.
    let mid = saturate(uv + 0.5 * protected_ray);
    let end_uv = saturate(uv + protected_ray);
    let middle = 0.5 - textureSample(sweep, field_sampler, mid).g;
    let last = -textureSample(sweep, field_sampler, end_uv).g;
    let second = middle > 0.0;
    let before = select(depth, middle, second);
    let after = select(middle, last, second);
    let fraction = before / max(before - after, 1e-6);
    let hit = select(0.0, 0.5, second) + 0.5 * fraction;
    return saturate(uv + hit * protected_ray);
}

// Refractive index of the human cornea. An artistic start, tune by eye.
const CORNEA_IOR: f32 = 1.376;
// Radius of the painted pupil around the middle of the iris sheet, and the soft
// edge outside it, in UV. IRIS_PUPIL_RADIUS_UV in generate_yura_face_maps.py.
const PUPIL_RADIUS_UV: f32 = 0.150;
const PUPIL_FADE_UV: f32 = 0.040;
// Full core plus full pool, the brightest the lower crescent can be.
const CAUSTIC_LIMIT: f32 = 0.92;

// Bend the view ray where it enters the cornea. `view_uv` is the tangential part
// of the direction to the viewer, so its length is the sine of incidence and
// Snell only divides it. Returns the bent xy and the cosine inside the eye, which
// stays above 0.68, so the iris slides less and never races away at the limbus.
fn corneal_refraction(view_uv: vec2<f32>, facing: f32) -> vec3<f32> {
    let incidence = saturate(facing);
    let sine_squared = (1.0 - incidence * incidence) / (CORNEA_IOR * CORNEA_IOR);
    return vec3<f32>(view_uv / CORNEA_IOR, sqrt(max(1.0 - sine_squared, 0.0)));
}

// Zero over the pupil as seen through the cornea. The glint stays on the surface
// while the iris moves below it, so at an angle the pupil can pass underneath.
fn off_pupil(iris_uv: vec2<f32>) -> f32 {
    return smoothstep(PUPIL_RADIUS_UV, PUPIL_RADIUS_UV + PUPIL_FADE_UV, length(iris_uv - 0.5));
}

fn corneal_highlights(uv: vec2<f32>, motion: vec2<f32>, light: f32) -> f32 {
    let top = length((uv - vec2<f32>(0.36, 0.32) - motion) * vec2<f32>(0.9, 1.1));
    let aa = clamp(0.55 * fwidth(top), 0.012, 0.10);
    let lit = saturate(light);
    let radius = 0.075 * mix(0.35, 1.0, lit);
    let reflection = 1.0 - smoothstep(radius - aa, radius + aa, top);
    // The transmitted caustic travels against the key. Leave a soft
    // luminous center when the broader pool of light falls into shadow.
    let lower = length((uv - vec2<f32>(0.60, 0.73) + 0.65 * motion) * vec2<f32>(0.65, 1.2));
    let blur = clamp(0.55 * fwidth(lower), 0.008, 0.08);
    let core = 1.0 - smoothstep(0.0, 0.048 + blur, lower);
    let pool = 1.0 - smoothstep(0.025 - blur, 0.082 + blur, lower);
    let caustic = clamp(0.38 * core + 0.54 * lit * pool, 0.0, CAUSTIC_LIMIT);
    return (0.75 + 1.15 * lit) * reflection + caustic;
}

// Share of a catchlight the upper lid leaves. It fades with the blink, and the
// lid's edge sweeps down the surface (v = 0 is the top). An open eye keeps it all.
fn lid_catch(blink: f32, v: f32) -> f32 {
    let lid_drop = 0.58 * blink;
    return (1.0 - smoothstep(0.20, 0.88, blink)) * smoothstep(lid_drop - 0.12, lid_drop, v);
}

// Peak of the brushed lobe: full gloss plus the crest of the grain.
const METAL_ANISO_LIMIT: f32 = 2.45;

// Shade held back from a face, so a building never blacks it out.
const FACE_SHADE_FLOOR: f32 = 0.35;
// Clears the fringe, lashes and nose, which the painted light already covers.
const HEAD_CLEARANCE_M: f32 = 0.30;
// About half a face wide, so a shadow edge or cascade seam fades across it.
const HEAD_SPREAD_M: f32 = 0.09;
// Full 7-tap head cascade PCF covers portraits, chase view, and the 7 m cascade
// seam; fade smoothly to 1 tap past it so distant crowds avoid 7x PCF overhead.
const HEAD_PCF_NEAR_M: f32 = 10.0;
const HEAD_PCF_FAR_M: f32 = 16.0;

// Share of the sun reaching the head past everything but the head itself.
@if(!PREPASS_PIPELINE)
fn head_sunlight(point: vec3<f32>, sun: vec3<f32>, pixel: vec2<f32>, distance_m: f32) -> f32 {
    let clear = point + sun * HEAD_CLEARANCE_M;
    let center_at = vec4<f32>(clear, 1.0);
    let center = fetch_directional_shadow(0u, center_at, sun, (view.view_from_world * center_at).z, pixel);
    if distance_m >= HEAD_PCF_FAR_M {
        return center;
    }
    let side = safe_normalize(
        cross(sun, select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(sun.y) > 0.9)),
        vec3<f32>(1.0, 0.0, 0.0),
    );
    let over = cross(side, sun);
    var ring_taps = array<vec2<f32>, 6>(
        vec2<f32>(1.0, 0.0), vec2<f32>(0.5, 0.866), vec2<f32>(-0.5, 0.866),
        vec2<f32>(-1.0, 0.0), vec2<f32>(-0.5, -0.866), vec2<f32>(0.5, -0.866),
    );
    var light = center;
    for (var i = 0u; i < 6u; i++) {
        let at = vec4<f32>(clear + (side * ring_taps[i].x + over * ring_taps[i].y) * HEAD_SPREAD_M, 1.0);
        light += fetch_directional_shadow(0u, at, sun, (view.view_from_world * at).z, pixel);
    }
    let blend = 1.0 - smoothstep(HEAD_PCF_NEAR_M, HEAD_PCF_FAR_M, distance_m);
    return mix(center, light / 7.0, blend);
}

// Clear midday sun from scenery::palette, linear RGB times lux. The painted colors
// are balanced for it, so it leaves them unchanged.
const MIDDAY_SUN: vec3<f32> = vec3<f32>(15500.0, 13950.0, 12710.0);
// Compress the hour's range. The fog tint already carries most of it.
const SUN_RESPONSE: f32 = 0.25;

@if(!PREPASS_PIPELINE)
fn sun_color() -> vec3<f32> {
    let ratio = lights.directional_lights[0].color.rgb / MIDDAY_SUN;
    return clamp(pow(max(ratio, vec3<f32>(0.0)), vec3<f32>(SUN_RESPONSE)), vec3<f32>(0.45), vec3<f32>(1.1));
}

// Derivative-smoothed surface fold and internal contour lines.
// Uniform early-out keeps faces, hair, eyes, lashes and opt-out materials at zero cost.
@if(!PREPASS_PIPELINE)
fn surface_crease(n: vec3<f32>, eye: vec3<f32>, distance_m: f32, style: u32) -> f32 {
    if silk.crease_strength <= 0.0 {
        return 0.0;
    }
    let nv = saturate(dot(n, eye));
    let threshold = clamp(silk.crease_threshold, 0.10, 0.85);
    let fold_rate = length(fwidth(n));
    let fold = smoothstep(threshold, threshold + CREASE_FOLD_BAND, fold_rate);
    let contour_edge = clamp(0.65 * threshold, 0.08, 0.35);
    let aa = select(clamp(0.75 * fwidth(nv), CREASE_AA_MIN, CREASE_AA_MAX), CREASE_AA_MIN, style == HYBRID);
    let contour = (1.0 - box_ramp(contour_edge - aa, contour_edge + aa, nv, hybrid_footprint(nv)))
        * smoothstep(0.06, 0.22, fold_rate);
    let raw = max(fold, 0.85 * contour);
    let dist_fade = 1.0 - smoothstep(CREASE_NEAR_M, CREASE_FAR_M, distance_m);
    return clamp(raw * saturate(silk.crease_strength) * CREASE_STYLE_GAIN[style] * dist_fade, 0.0, CREASE_MAX_DARKEN);
}

// Apply the same ink to the diffuse and the uncoated lantern color.
fn surface_ink(dye: vec3<f32>, edge_shade: f32, crease: f32, shade: vec3<f32>) -> vec3<f32> {
    let color = dye * edge_shade;
    if crease > 0.0 {
        let crease_tint = mix(shade * 0.45, vec3<f32>(0.08, 0.06, 0.11), 0.35);
        return mix(color, color * crease_tint, crease);
    }
    return color;
}

// Brightest channel of the edge light. Past this, bloom outlines the whole body.
const RIM_LIMIT: f32 = 0.70;

@if(!PREPASS_PIPELINE)
@fragment
fn fragment(in: Surface, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let distance_m = distance(view.world_position, in.point);
    if silk.kind == HULL {
        return vec4<f32>(mix(silk.color.rgb, fog.base_color.rgb, mist(distance_m)), silk.color.a);
    }
    let n = safe_normalize(select(in.normal, -in.normal, two_sided() && !front), vec3<f32>(0.0, 1.0, 0.0));
    let eye = safe_normalize(view.world_position - in.point, vec3<f32>(0.0, 0.0, 1.0));
    let sun = lights.directional_lights[0].direction_to_light;
    let local = transpose(mat3x3<f32>(in.right, in.up, cross(in.right, in.up)));
    let gaze = local * eye;
    let halfway = safe_normalize(eye + sun, n);
    let spread = min(normal_spread(n) + unresolved_relief(grain_uv(in.uv)), SPREAD_LIMIT);
    var uv = in.uv;
    var iris_light = 0.0;
    var cornea = 0.0;
    if silk.custom == 0u && silk.kind == IRIS {
        let depth = max(0.0, 1.0 - 4.0 * dot(uv - 0.5, uv - 0.5));
        uv += depth * vec2<f32>(gaze.x, -gaze.y) * 0.075 / max(gaze.z, 0.5);
    } else if silk.kind == IRIS && silk.has_sweep != 0u {
        let frame = iris_frame(in.point, in.uv, n);
        let hdmf = textureSample(sweep, field_sampler, in.uv);
        let entry = corneal_refraction(frame * eye, dot(n, eye));
        uv = recessed_uv(in.uv, entry.xy, entry.z, hdmf.g);
        let light = smoothstep(-0.45, 0.48, dot(n, sun));
        let lobe = textureSample(sweep, field_sampler, uv).r;
        let nh = saturate(dot(n, halfway));
        let clear = off_pupil(uv);
        iris_light = 0.2 * lobe * smoothstep(0.4, 0.8, nh) * smoothstep(0.15, 1.0, light) * clear;
        let drift = frame * (0.04 * sun + 0.02 * eye);
        let motion = drift * min(1.0, 0.05 / max(length(drift), 1e-6));
        cornea = (0.30 * hdmf.b + corneal_highlights(in.uv, motion, light)) * clear;
    }
    var base = silk.color.rgb * textureSample(paint, brush, uv).rgb;
    let albedo = base;
    var key = smoothstep(0.05, 0.13, dot(n, sun));
    // How near skin is to the light, for the hue of its shade.
    var warmth = key;
    var glint = vec3<f32>(0.0);
    var accent = vec3<f32>(0.0);
    var metal_aniso = vec3<f32>(0.0);
    var scatter = 0.0;
    var hair_sweep = 1.0;
    var grain = 0.0;
    var shade = vec3<f32>(0.54, 0.48, 0.75);
    if silk.custom != 0u {
        shade = silk.shade.rgb;
    }
    if silk.kind == FACE && silk.has_sweep != 0u {
        let face_map = textureSample(sweep, field_sampler, uv);
        let face = face_light(uv, local * sun, local * n, face_map.rg);
        key = face.x;
        warmth = face.x;
        scatter = face.y;
        if silk.custom == 0u {
            shade = silk.shade.rgb * vec3<f32>(0.96, 0.91, 1.04);
            base = portrait(base, uv) * vec3<f32>(1.12, 1.04, 1.06);
        } else if (silk.has_sweep & SWEEP_FACE_AUX_BA) != 0u {
            // Wire authored RGBA face-map channels (yura_face_sdf.png):
            // B = cheek/nose blush warmth; A = brow/chin/fringe portrait occlusion.
            // Explicit SWEEP_FACE_AUX_BA gate keeps external RGB face maps
            // (opaque alpha 1.0, arbitrary B > 0) from applying unintended blush.
            let face_aux = face_map.ba;
            let blush = saturate(face_aux.x);
            base *= mix(vec3<f32>(1.0), FACE_BLUSH_TINT, blush * FACE_BLUSH_STRENGTH);
            scatter = saturate(scatter + blush * FACE_BLUSH_SCATTER * key);
            let face_occ = (1.0 - saturate(face_aux.y)) * FACE_MAP_AO_WEIGHT;
            key *= 1.0 - 0.55 * face_occ;
            shade *= saturate(vec3<f32>(1.0) - face_occ * SKIN_AO_BIAS);
        }
    } else if silk.kind == FACE {
        key = custom_face_light(local * sun, local * n);
        // The ramp spans the whole head, so its band is broad. Halve it.
        let ramp = custom_face_ramp(local * sun, local * n);
        scatter = 2.0 * ramp * (1.0 - ramp);
        warmth = ramp;
        if silk.custom != 0u {
            key *= mapless_face_relief(local * sun, local * n, ramp);
        }
    } else if silk.custom != 0u && (silk.kind == IRIS || silk.kind == SCLERA) {
        // The upper lid stays on the surface even when the iris recedes.
        // Track live VRM blink weight so upper-lid shadow sweeps down and
        // corneal highlights attenuate smoothly before the lids close.
        let blink = saturate(
            silk.expression.y
                + 0.18 * saturate(silk.expression.z)
                + 0.12 * saturate(silk.expression.w),
        );
        let lid_drop = 0.58 * blink;
        let lid_shadow = mix(0.81, 1.0, smoothstep(0.08 + lid_drop, 0.43 + lid_drop, in.uv.y));
        let lid_close = 1.0 - 0.72 * smoothstep(0.55, 0.98, blink);
        key = (0.86 + 0.14 * smoothstep(-0.45, 0.48, dot(n, sun))) * lid_close;
        base *= lid_shadow * lid_close;
        let glint_vis = lid_catch(blink, in.uv.y);
        if silk.kind == IRIS && silk.has_sweep != 0u {
            accent = (iris_light * (0.12 + base) + silk.highlight.rgb * cornea) * glint_vis;
        } else if silk.kind == IRIS {
            let center = vec2<f32>(0.36, 0.32) + vec2<f32>(0.12, -0.08) * gaze.xy;
            let spot = length(uv - center);
            let soft = clamp(0.55 * fwidth(spot), 0.012, 0.12);
            accent = silk.highlight.rgb * 1.9 * (1.0 - smoothstep(0.075 - soft, 0.075 + soft, spot)) * glint_vis;
        }
    } else if silk.kind == CLOTH {
        let diffuse = dot(n, sun);
        let hem = smoothstep(-0.46, -0.30, diffuse);
        key = 0.24 * hem + 0.76 * smoothstep(0.12, 0.24, diffuse);
        shade *= vec3<f32>(0.78, 0.78, 0.86);
        // Roughness 0.75 is cotton. Wool at 0.9 spreads a weaker lobe.
        let rough = silk.fabric.y;
        let sheen = smoothstep(1.0 - 0.35 * rough, 1.0 - 0.05 * rough, dot(n, halfway));
        let strength = 1.0 - 3.3 * max(rough - 0.75, 0.0);
        base *= 1.0 + 0.06 * weave(uv);
        accent = (0.12 * base + vec3<f32>(0.012, 0.011, 0.016)) * sheen * strength * key;
    } else if silk.kind == SKIN {
        shade = silk.shade.rgb;
        scatter = scatter_band(dot(n, sun));
    } else if silk.kind == SCLERA && silk.custom == 0u {
        key = 1.0;
        // Both eye sheets start at the upper lid (v = 0).
        base *= mix(vec3<f32>(0.57, 0.54, 0.82), vec3<f32>(1.08, 1.19, 1.46), smoothstep(0.18, 0.34, uv.y));
    } else if silk.kind == LEATHER {
        let sheen = smoothstep(0.84, 0.9, dot(n, halfway));
        grain = weave(grain_uv(uv));
        base *= 1.0 + 0.05 * grain;
        accent = vec3<f32>(0.075, 0.06, 0.115) * sheen * (1.0 + 0.35 * grain);
    } else if silk.kind == TIGHTS {
        base *= 1.0 + 0.08 * weave(uv);
        let gloss = anisotropic_sheen(n, in.up, eye, halfway, 0.0, spread);
        accent = mix(vec3<f32>(0.35), base, 0.4) * gloss * key;
    } else if silk.kind == SATIN {
        // The floats throw a pale band. Light through the thread leaves lower
        // and takes the dye.
        let cycles = silk.fabric.w;
        let thread = 0.03 * sin(uv.x * cycles * TAU) * float_fade(uv.x, cycles);
        let gloss = anisotropic_sheen(n, in.up, eye, halfway, 0.14 + thread, spread);
        let dyed = anisotropic_sheen(n, in.up, eye, halfway, -0.20 + thread, spread);
        accent = (mix(vec3<f32>(1.0), base * 2.0, 0.45) * 0.9 * gloss + base * 1.1 * dyed) * key;
    } else if silk.kind == METAL {
        // Brush strokes run along U. Metal tints its own highlight.
        let cycles = silk.fabric.w;
        let brushed = sin(uv.y * cycles * TAU) * detail_fade(uv, cycles);
        let gloss = anisotropic_sheen(n, in.up, eye, halfway, 0.0, spread);
        // The grain trough must not subtract light where the lobe has faded out.
        metal_aniso = base * clamp(2.4 * gloss + 0.05 * brushed, 0.0, METAL_ANISO_LIMIT);
        accent = base * (2.4 * gloss * key + 0.12 + 0.05 * brushed);
        base *= 0.55 + 0.05 * brushed;
    } else if silk.kind == JEWEL {
        let gloss = smoothstep(0.93, 0.97, dot(n, halfway));
        accent = vec3<f32>(2.4, 2.1, 1.5) * gloss + 0.21 * base;
    } else if silk.kind == HAIR {
        shade = silk.shade.rgb;
        if silk.custom == CUSTOM_YURA {
            base *= mix(vec3<f32>(1.0), vec3<f32>(1.9, 1.14, 1.65), smoothstep(0.61, 1.0, uv.y));
        }
        if silk.has_sweep != 0u {
            hair_sweep = textureSample(sweep, field_sampler, uv).r;
        }
        var strand = in.up;
        if silk.style == HYBRID {
            strand = strand_axis(in.point, uv, n, in.up);
        }
        let rooting = root_axis(in.point, uv, n, in.up);
        let tail_m = root_distance_m(in.point, vec2<f32>(uv.x, 1.0 - uv.y));
        accent = hair_ring(n, in.up, strand, eye, sun, uv, base, spread, rooting, tail_m, root_distance_m(in.point, uv), hair_sweep);
    } else if silk.kind == IRIS && silk.custom == 0u {
        let glint = local * halfway;
        // Keep the corneal reflection below the upper lash and off the pupil.
        let center = vec2<f32>(0.50 + 0.26 * glint.x, 0.34 - 0.10 * glint.y);
        let spot = length((in.uv - center) * vec2<f32>(0.88, 1.12));
        let soft = clamp(fwidth(spot) * 0.5, 0.012, 0.09);
        let reflection = 1.0 - smoothstep(0.087-soft, 0.087+soft, spot);
        let caustic = smoothstep(0.52, 0.81, uv.y) * (1.0 - smoothstep(0.37, 0.45, length(uv-0.5)));
        base *= mix(vec3<f32>(0.53, 0.50, 0.78), vec3<f32>(1.15, 1.29, 1.36), smoothstep(0.21, 0.59, uv.y));
        // The same closure that `fit` draws the lids with.
        let blink = saturate(silk.expression.y + dot(silk.expression.zw, vec2<f32>(0.26, 0.18)));
        accent = (4.0 * silk.highlight.rgb * reflection + vec3<f32>(0.04, 0.27, 0.24) * caustic)
            * lid_catch(blink, in.uv.y);
        key = 1.0;
    }
    // Daylight relative to clear noon: about 0.1 at night, 0.5 in dusk rain.
    let tint = fog.base_color.rgb / vec3<f32>(0.54, 0.79, 1.0);
    let daylight = saturate(dot(tint, LUMA));
    let style = min(silk.style, ZZZ);
    scatter *= SCATTER_GAIN[style] * mix(0.55, 1.0, daylight);
    // ZZZ keeps the cel look above. Painted eyes, lashes and facial details
    // keep it in every style, and Hybrid also keeps it on hair.
    let semi_pbr = silk.style != ZZZ && silk.kind != IRIS && silk.kind != SCLERA
        && silk.kind != LASH && silk.kind != DETAIL
        && (silk.kind != HAIR || silk.style == ENDFIELD);
    let pile = semi_pbr && pile_fabric();
    if semi_pbr {
        let diffuse = dot(n, sun);
        let wide = smoothstep(-0.32, 0.64, diffuse);
        if silk.kind == HAIR {
            key = wide;
            accent += strand_specular(n, in.up, halfway, uv, base, spread, hair_sweep);
        } else if silk.kind == TIGHTS || silk.kind == SATIN {
            // These already carry an anisotropic lobe. Nylon also has a fine nap.
            key = wide;
            if silk.kind == TIGHTS {
                accent += 0.30 * fuzz(n, eye, sun, halfway, 0.7, base);
            }
        } else {
            let surface = response();
            let f0 = mix(vec3<f32>(0.04), albedo, surface.metallic);
            let alpha = widened(surface.roughness, spread);
            let specular = sun_specular(n, eye, sun, f0, alpha, spread);
            if silk.kind == FACE {
                if silk.style == ENDFIELD {
                    // Soften the painted sweep without losing the nose and cheek split.
                    key = mix(custom_face_light(local * sun, local * n), key, 0.45);
                }
                accent += specular;
            } else if silk.kind == METAL {
                // Preserve brushed anisotropic sheen alongside GGX specular instead of
                // overwriting the METAL anisotropy lobe in Hybrid/Endfield.
                key = wide;
                let aniso = saturate(silk.fabric.z);
                accent = mix(specular, specular * 0.45 + metal_aniso * wide * 0.75, aniso);
            } else if pile {
                key = wide;
                // Replace Charlie. The reciprocal layer is composed after shadows.
                accent = specular;
            } else {
                key = wide;
                if silk.kind == SKIN {
                    // Light wraps further through skin, which keeps the neck near the face.
                    key = mix(0.16, 1.0, smoothstep(-0.42, 0.62, diffuse));
                    warmth = key;
                }
                accent = specular + surface.fuzz * fuzz(n, eye, sun, halfway, surface.roughness, base);
            }
            // Pores break up the highlight while they can still be drawn.
            accent *= 1.0 + 0.35 * grain;
            if silk.kind == LEATHER || silk.kind == METAL || silk.kind == JEWEL {
                accent = (accent + surroundings(n, eye, f0, surface.roughness)) * (1.0 + 0.30 * silk.wet);
                glint = lamp_specular(in.clip.xy, in.point, n, eye, f0, alpha);
            }
            // Metal reflects light it would otherwise scatter; keep subtle brushed grain on METAL.
            base = mix(base, 0.35 * albedo, select(surface.metallic, 0.65 * surface.metallic, silk.kind == METAL));
        }
        if silk.kind == FACE || silk.kind == SKIN {
            shade *= mix(SHADE_DEEP, SHADE_WARM, saturate(warmth));
        }
        // Shadows lose part of their violet and pick up more sky from above
        // than from the ground.
        let grey = vec3<f32>(dot(shade, LUMA));
        shade = mix(grey, shade, 0.72) * mix(0.84, 1.10, 0.5 + 0.5 * n.y);
    }
    accent += base * SCATTER_ADD * scatter;
    // Cast shade removes sunlight only, so shaded paint keeps its ambient color.
    // Everything on the head shares one soft lookup and never shadows itself.
    let head = silk.kind == FACE || silk.kind == HAIR || silk.kind == IRIS
        || silk.kind == LASH || silk.kind == SCLERA || silk.kind == DETAIL;
    let occlusion = occlusion_response(silk.kind);
    var sunlight = 1.0;
    if (lights.directional_lights[0].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        if head {
            sunlight = head_sunlight(in.point, sun, in.clip.xy, distance_m);
        } else {
            let caster = vec4<f32>(in.point, 1.0);
            let view_z = (view.view_from_world * caster).z;
            sunlight = fetch_directional_shadow(0u, caster, n, view_z, in.clip.xy);
        }
        let contact_weight = occlusion.y * CONTACT_GAIN[style];
        if contact_weight > 0.0 && sunlight > 0.0 && dot(n, sun) > 0.0
            && distance_m < CONTACT_SHADOW_FAR_M
        {
            let contact_fade = 1.0 - smoothstep(CONTACT_SHADOW_NEAR_M, CONTACT_SHADOW_FAR_M, distance_m);
            let contact = mix(1.0, touching(in.point, sun), contact_weight * contact_fade);
            sunlight *= contact;
        }
    }
    if head && silk.kind != HAIR {
        sunlight = mix(FACE_SHADE_FLOOR, 1.0, sunlight);
    }
    key *= sunlight;
    scatter *= sunlight;
    accent *= mix(0.35, 1.0, sunlight);
    if silk.kind == HAIR {
        accent *= min(1.0, mix(HAIR_LIMIT.x, HAIR_LIMIT.y, sunlight) / max(max(accent.r, accent.g), max(accent.b, 0.001)));
    }
    var ao = 1.0;
    var ao_tint = vec3<f32>(1.0);
    let ao_weight = occlusion.x * AO_GAIN[style];
    if ao_weight > 0.0 {
        let open = ambient_occlusion(in.clip.xy);
        let occluded = (1.0 - open) * ao_weight;
        ao = 1.0 - occluded;
        let skin_bias = select(vec3<f32>(1.0), SKIN_AO_BIAS, silk.kind == FACE || silk.kind == SKIN);
        ao_tint = saturate(vec3<f32>(1.0) - occluded * skin_bias);
    }
    let sunny = vec3<f32>(1.25, 1.17, 1.13) * sun_color();
    var color = base * mix(shade, sunny, key);
    let under = silk.under.rgb * mix(vec3<f32>(0.62, 0.46, 0.60), sunny, key);
    if silk.kind == TIGHTS {
        // Yarn coverage grows with the path length through the knit.
        let a = 1.0 - exp(-max(silk.fabric.x, 0.0) / 40.0);
        let coverage = 1.0 - pow(max(1.0 - a, 0.0), 1.0 / max(dot(n, eye), 0.2));
        color = mix(under, color, coverage);
    }
    var opening = 0.0;
    if silk.kind == LACE {
        opening = eyelets(uv);
        color = mix(color, under, opening);
    }
    let portrait = silk.kind == FACE || silk.kind == IRIS || silk.kind == SCLERA;
    let wash = mix(vec3<f32>(1.0), tint, select(0.62, 0.46, portrait));
    var specular = accent * mix(wash, vec3<f32>(1.0), select(0.0, 0.86, silk.kind == IRIS)) * mix(0.35, 1.0, ao);
    // Threads reflect. The eyelets between them don't.
    specular *= 1.0 - opening;
    color *= mix(vec3<f32>(1.0), SCATTER_TINT, saturate(scatter));

    let surface_rim = rim_response(silk.kind);
    let grazing = 1.0 - saturate(dot(n, eye));
    // Hybrid averages the rim over the whole pixel, so a thin lock or hem cannot
    // flash as it crosses one. The other styles blur its ends by a capped amount.
    let aa = select(min(0.16, 0.5 * fwidth(grazing)), 0.0, style == HYBRID);
    let edge = box_ramp(surface_rim.y - aa, surface_rim.y + surface_rim.z * RIM_SPREAD[style] + aa,
        grazing, hybrid_footprint(grazing));
    let side = smoothstep(-0.32, 0.38, dot(n, sun));
    // Darken the shadow side before its rim so pale streets and noon sky
    // don't swallow the outline.
    let painted = portrait || silk.kind == LASH || silk.kind == DETAIL;
    let edge_shade = 1.0 - select(EDGE_SHADE[style], 0.0, painted) * daylight * (1.0 - side) * smoothstep(0.30, 0.80, grazing);
    let crease = surface_crease(n, eye, distance_m, style);
    color = surface_ink(color, edge_shade, crease, shade);
    var lamp_color = 0.12 + color;
    if pile {
        let x = saturate(dot(n, eye));
        let z = saturate(dot(n, sun));
        let vl = dot(eye, sun);
        let v = (clamp(silk.fabric.y, 0.60, 0.90) - 0.75) / 0.15;
        let strength = saturate(silk.fabric.z);
        let viewer = sheen_ltc(x, v);
        let light = sheen_ltc(z, v);
        // Bound both directions by the smaller density and reserve the larger albedo.
        let sheen = min(sheen_density(viewer, x, z, vl), sheen_density(light, z, x, vl));
        let direct = 1.0 - strength * max(viewer.z, light.z);
        let fill = 1.0 - strength * viewer.z;
        let diffuse = base * mix(shade * fill, sunny * direct, key);
        color = surface_ink(diffuse, edge_shade, crease, shade);
        lamp_color *= fill;
        // sunny already includes Lambert's 1/pi. Convert the BRDF to that scale
        // and use the cloth's wash and AO without the painted accent's shadow floor.
        let pile_sun = sunny * wash * ao_tint;
        specular = specular * direct + pile_sun * ((0.5 * TAU) * strength * sheen * z * sunlight);
    }
    var lit = color * wash * ao_tint;
    // Sky light reaches upward-facing edges first, and a cast shadow leaves
    // only that sky rim, except on a face, whose eyes and lashes share its floor.
    let rim = mix(silk.rim_fill * mix(0.50, 1.0, 0.5 + 0.5 * n.y), silk.rim_key, side * sunlight)
        * mix(vec3<f32>(1.0), base, surface_rim.w) * mix(0.45, 1.0, ao);
    // Leave less room for the rim on surfaces that are already bright.
    let room = 1.0 / max(1.0 + dot(lit, LUMA), 1e-5);
    // Lamps shine through skin too, whatever the sun does. The same blood tints
    // them, and creases that hold the sky back hold this back as well.
    var lamp_scatter = vec3<f32>(0.0);
    if silk.kind == FACE || silk.kind == SKIN {
        lamp_scatter = SCATTER_ADD * SCATTER_GAIN[style] * ao_tint;
    }
    lit += lantern_scattered(in.clip.xy, in.point, n, lamp_scatter) * lamp_color + specular + glint;
    var glow = rim * edge * surface_rim.x * RIM_GAIN[style] * room;
    glow *= min(1.0, RIM_LIMIT / max(max(glow.r, glow.g), max(glow.b, 0.001)));
    return vec4<f32>(mix(lit + glow, fog.base_color.rgb, mist(distance_m)), 1.0);
}
