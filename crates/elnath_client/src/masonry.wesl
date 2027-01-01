import bevy_pbr::render::{
    clustered_forward as clusters,
    forward_io::VertexOutput,
    mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT,
    mesh_view_bindings::{clustered_lights, fog, globals, lights, view},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    pbr_bindings::{occlusion_sampler, occlusion_texture},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{apply_pbr_lighting, calculate_diffuse_color, calculate_F0_dielectric},
    pbr_lighting::{
        D_GGX, EnvBRDFApprox, F_AB, F_Schlick_vec, LAYER_BASE, LightingInput,
        V_SmithGGXCorrelated, perceptualRoughnessToRoughness, point_light,
    },
};
@if(CONTACT_SHADOWS && DEPTH_PREPASS)
import bevy_pbr::{ssr::raymarch, render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture}, render::view_transformations::position_world_to_ndc};

const MAX_WALL_BLOCKERS = 16u;
const COBBLE_SEAM_EPS_M = 0.002;
const COBBLE_TILE_M = 1.6;
const COBBLE_COURSE_M = 0.16;
const COBBLE_ROAD_TRANSITION_M = 2.4;
const COBBLE_TAU = 6.2831853;

// Matches Weathered in masonry.rs.
struct Weathered {
    air: Air,
    // Rain film, from 0 (dry) to 1 (storm).
    wet: f32,
    // How far a soaked surface darkens, from 0 (metal) to 1 (open stone).
    porosity: f32,
    // Share of level ground that can hold standing water.
    pooling: f32,
    // Victorian noir dusk/night shadow-contrast strength, from 0 (day) to 1 (night).
    nocturne: f32,
    // Plaza cobble seam frame: (center_x, center_z, unused, outer_half_m).
    plaza: vec4<f32>,
    // Active building wall-blocker count in .x (0..=MAX_WALL_BLOCKERS).
    blocker_meta: vec4<u32>,
    // Building opaque wall footprints (min_x, min_z, max_x, max_z) in world metres.
    blocker_xz: array<vec4<f32>, 16>,
    // Building opaque wall spans (min_y, max_y) in world metres, then the height where
    // brick gives way to plaster. All-plaster houses put it below their walls.
    blocker_y: array<vec4<f32>, 16>,
    // Rain falling now, from 0 to 1.
    rain: f32,
    // Emission of the lit window paper in .rgb, zero by day.
    pane_glow: vec4<f32>,
    // Front-wall glass of each blocker's house (min_x, min_y, max_x, max_y).
    pane_rects: array<array<vec4<f32>, 4>, 16>,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> masonry: Weathered;
// Per texel of the region, 0 under open sky, else the height in centimetres
// below which a roof keeps it dry.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var rain_mask: texture_2d<u32>;
const RAIN_MASK_CELL_M = 0.0625;
// Roofs and hoods at their own cover height stay in the rain.
const RAIN_MASK_UNDER_M = 0.15;

fn rain_texel(cell: vec2<i32>, height: f32) -> f32 {
    let side = vec2<i32>(textureDimensions(rain_mask));
    if any(cell < vec2<i32>(0)) || any(cell >= side) {
        return 1.0;
    }
    let cm = textureLoad(rain_mask, cell, 0).r;
    return select(1.0, 0.0, cm > 0u && height < f32(cm) * 0.01 - RAIN_MASK_UNDER_M);
}

// Share of the rain that lands around a point, soft across a drip line.
fn rain_exposure(p: vec3<f32>) -> f32 {
    let at = p.xz / RAIN_MASK_CELL_M - 0.5;
    let cell = vec2<i32>(floor(at));
    let f = fract(at);
    return mix(
        mix(rain_texel(cell, p.y), rain_texel(cell + vec2<i32>(1, 0), p.y), f.x),
        mix(rain_texel(cell + vec2<i32>(0, 1), p.y), rain_texel(cell + vec2<i32>(1, 1), p.y), f.x),
        f.y,
    );
}

struct AlignedCobble {
    uv: vec2<f32>,
    tangent: vec4<f32>,
}

// Whole number of cobble tiles around the plaza circumference, anchored near
// the road-mouth radius so both the inner inlay and outer border share one
// continuous concentric U-phase without a ring-count step at r = 2.40 m.
fn cobble_plaza_tiles(outer_h: f32) -> f32 {
    let ref_r = outer_h + COBBLE_COURSE_M;
    return max(floor(COBBLE_TAU * ref_r / COBBLE_TILE_M + 0.5), 1.0);
}

// Angle around the plaza centre as a fraction of one full turn, measured from
// each cardinal axis so none of the four road mouths crosses an atan2 branch cut.
fn cobble_sector_turn(rel: vec2<f32>) -> f32 {
    let abs_rel = abs(rel);
    if max(abs_rel.x, abs_rel.y) <= 1e-6 {
        return 0.0;
    }
    if abs_rel.x >= abs_rel.y {
        if rel.x >= 0.0 {
            return atan2(rel.y, rel.x) / COBBLE_TAU;
        }
        return 0.5 + atan2(-rel.y, -rel.x) / COBBLE_TAU;
    }
    if rel.y >= 0.0 {
        return 0.25 + atan2(-rel.x, rel.y) / COBBLE_TAU;
    }
    return 0.75 + atan2(rel.x, -rel.y) / COBBLE_TAU;
}

// The plaza's angle has to wrap somewhere, and a 2x2 pixel quad across the wrap
// would sample the coarsest mip. Returns whichever copy of U, cut on the NE or
// on the SW diagonal, is continuous across this quad. `period` is a whole
// number of tiles, so both copies read the same texels. Call from uniform
// control flow only.
fn unbroken_u(u: f32, period: f32) -> f32 {
    let shifted = select(u, u + period, u < 0.375 * period);
    let use_shifted = fwidthCoarse(shifted) < fwidthCoarse(u) - 0.5 * period;
    return select(u, shifted, use_shifted);
}

// Smoothly eases an entering road apron from the concentric plaza border into
// straight street courses over COBBLE_ROAD_TRANSITION_M metres.
fn align_entering_road(
    rel: vec2<f32>,
    along: f32,
    across: f32,
    quadrant: f32,
    outer_h: f32,
    rect_t: vec4<f32>,
) -> AlignedCobble {
    let apron_tiles = cobble_plaza_tiles(outer_h);
    let base_u = quadrant * apron_tiles * COBBLE_TILE_M;
    let rect_uv = vec2<f32>(base_u + across, along);
    let blend = smoothstep(0.0, 1.0, (along - outer_h) / COBBLE_ROAD_TRANSITION_M);
    if blend >= 1.0 {
        return AlignedCobble(rect_uv, rect_t);
    }
    let r = max(length(rel), 1e-4);
    let local_turn = atan2(across, max(along, 1e-5)) / COBBLE_TAU;
    let polar_uv = vec2<f32>((quadrant + local_turn) * apron_tiles * COBBLE_TILE_M, r);
    let polar_t = vec3<f32>(-rel.y / r, 0.0, rel.x / r);
    let blended_t = safe_normalize(
        mix(polar_t, rect_t.xyz, blend),
        safe_normalize(rect_t.xyz, vec3<f32>(1.0, 0.0, 0.0)),
    );
    return AlignedCobble(mix(polar_uv, rect_uv, blend), vec4<f32>(blended_t, rect_t.w));
}

// Anchors cobble UVs and tangent frames to the plaza centre so courses, mortar
// joints and normal-map orientation cross inner-plaza and road-to-plaza seams
// continuously along the full perimeter.
fn align_cobble_uv(
    world_xz: vec2<f32>,
    uv: vec2<f32>,
    tangent: vec4<f32>,
    plaza: vec4<f32>,
) -> AlignedCobble {
    let outer_h = plaza.w;
    if outer_h <= 0.0 {
        return AlignedCobble(uv, tangent);
    }
    let rel = world_xz - plaza.xy;
    let abs_rel = abs(rel);
    let max_rel = max(abs_rel.x, abs_rel.y);

    // Unified concentric plaza parameterization across both the inner ring inlay
    // and outer border strip: eliminates ring-count U discontinuities across the
    // full inner perimeter (including r = 2.40 m and corners) and hands off
    // seamlessly to all four entering road aprons at outer_h.
    if max_rel <= outer_h + COBBLE_SEAM_EPS_M {
        let r = max(length(rel), 1e-4);
        let tiles = cobble_plaza_tiles(outer_h);
        let polar_uv = vec2<f32>(cobble_sector_turn(rel) * tiles * COBBLE_TILE_M, r);
        let polar_t = vec4<f32>(-rel.y / r, 0.0, rel.x / r, -1.0);
        return AlignedCobble(polar_uv, polar_t);
    }

    // Road slabs and crowned carriageways outside the plaza.
    let ew_road = abs(tangent.z) > abs(tangent.x);
    if ew_road {
        if abs_rel.y <= outer_h + COBBLE_SEAM_EPS_M {
            let east = rel.x >= 0.0;
            let along = abs_rel.x;
            let across = select(-rel.y, rel.y, east);
            let quadrant = select(0.5, 0.0, east);
            let rect_t = select(vec4<f32>(-tangent.xyz, tangent.w), tangent, east);
            return align_entering_road(rel, along, across, quadrant, outer_h, rect_t);
        }
        return AlignedCobble(vec2<f32>(rel.y, rel.x), tangent);
    }
    if abs_rel.x <= outer_h + COBBLE_SEAM_EPS_M {
        let south = rel.y >= 0.0;
        let along = abs_rel.y;
        let across = select(rel.x, -rel.x, south);
        let quadrant = select(0.75, 0.25, south);
        let rect_t = select(
            vec4<f32>(tangent.xyz, -tangent.w),
            vec4<f32>(-tangent.xyz, -tangent.w),
            south,
        );
        return align_entering_road(rel, along, across, quadrant, outer_h, rect_t);
    }
    return AlignedCobble(vec2<f32>(rel.x, rel.y), tangent);
}

// Analytical visibility in [0, 1] from a surface point to a gaslamp against all
// active opaque building wall blockers. Zero extra shadow-map passes.
fn lamp_wall_visibility(point: vec3<f32>, face: vec3<f32>, lamp_pos: vec3<f32>) -> f32 {
    let count = min(masonry.blocker_meta.x, MAX_WALL_BLOCKERS);
    if count == 0u {
        return 1.0;
    }
    let origin = point + face * WALL_SURFACE_BIAS_M;
    let seg = lamp_pos - origin;
    let seg_len = length(seg);
    if seg_len <= 1e-4 {
        return 1.0;
    }
    let seg_min_xz = min(origin.xz, lamp_pos.xz);
    let seg_max_xz = max(origin.xz, lamp_pos.xz);
    var vis = 1.0;
    for (var b = 0u; b < count; b++) {
        let b_xz = masonry.blocker_xz[b];
        if seg_max_xz.x < b_xz.x || seg_min_xz.x > b_xz.z
            || seg_max_xz.y < b_xz.y || seg_min_xz.y > b_xz.w {
            continue;
        }
        let b_y = masonry.blocker_y[b].xy;
        vis = min(vis, wall_blocker_visibility(origin, seg, seg_len, b_xz, b_y));
        if vis <= 0.001 {
            return 0.0;
        }
    }
    return vis;
}

// Hit distance (m) over which a mirrored house fades back to the sky.
const FACADE_FADE_M = vec2<f32>(9.0, 18.0);
// Perceptual roughness over which wet setts stop mirroring houses.
const FACADE_ROUGH_FADE = vec2<f32>(0.16, 0.38);
// Smallest silhouette feather (m), and its growth per metre of travel and unit alpha.
const FACADE_EDGE_M = 0.10;
const FACADE_SPREAD = 0.9;
// Walls darken toward the pavement over this height (m).
const FACADE_FOOT_M = 2.5;
const FACADE_FOOT_SHADE = 0.55;
// Linear average of the facade kit's plaster and brick tints.
const FACADE_PLASTER = vec3<f32>(0.566, 0.491, 0.358);
const FACADE_BRICK = vec3<f32>(0.275, 0.093, 0.063);
// Brightest channel of the window glow that the setts can mirror.
const PANE_GLOW_CAP = 2.0;

// Share of a square footprint, 2 * half_m wide, that a house's front glass fills.
fn pane_cover(at: vec2<f32>, half_m: f32, b: u32) -> f32 {
    var cover = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let pane = masonry.pane_rects[b][i];
        let span = max(min(at + half_m, pane.zw) - max(at - half_m, pane.xy), vec2<f32>(0.0));
        let share = span / (2.0 * half_m);
        cover += share.x * share.y;
    }
    return min(cover, 1.0);
}

struct PaneHit {
    b: u32,
    // Coverage of the wall that carries the glass, zero off its front face.
    cover: f32,
}

// Glass seen at a mirrored wall hit, filtered wider with roughness and travel.
fn pane_hit(origin: vec3<f32>, ray: vec3<f32>, rough: f32, hit: PaneHit, enter: f32) -> f32 {
    if hit.cover <= 0.0 {
        return 0.0;
    }
    let at = origin.xy + ray.xy * enter;
    let half_m = FACADE_EDGE_M + FACADE_SPREAD * rough * rough * enter;
    return hit.cover * pane_cover(at, half_m, hit.b);
}

struct Mirrored {
    // Premultiplied wall colour and coverage.
    walls: vec4<f32>,
    // Radiance of the lit windows in those walls.
    glow: vec3<f32>,
}

// The houses that a unit ray from the paving meets, as premultiplied wall
// colour and coverage. It keeps the two nearest walls, so the soft outline of
// one house opens onto the next house and not onto the sky.
fn facade_mirror(origin: vec3<f32>, ray: vec3<f32>, rough: f32) -> Mirrored {
    let count = min(masonry.blocker_meta.x, MAX_WALL_BLOCKERS);
    var near = vec4<f32>(0.0);
    var far = vec4<f32>(0.0);
    var near_m = FACADE_FADE_M.y;
    var far_m = FACADE_FADE_M.y;
    var near_hit = PaneHit(0u, 0.0);
    var far_hit = PaneHit(0u, 0.0);
    for (var b = 0u; b < count; b++) {
        let b_xz = masonry.blocker_xz[b];
        let gap = max(max(b_xz.xy - origin.xz, origin.xz - b_xz.zw), vec2<f32>(0.0));
        let gap2 = dot(gap, gap);
        // Ground under a house mirrors no street.
        if gap2 <= 0.0 {
            return Mirrored(vec4<f32>(0.0), vec3<f32>(0.0));
        }
        if gap2 >= FACADE_FADE_M.y * FACADE_FADE_M.y {
            continue;
        }
        let b_y = masonry.blocker_y[b];
        let ix = slab_interval(origin.x, ray.x, b_xz.x, b_xz.z);
        let iy = slab_interval(origin.y, ray.y, b_y.x, b_y.y);
        let iz = slab_interval(origin.z, ray.z, b_xz.y, b_xz.w);
        let enter = max(ix.x, max(iy.x, iz.x));
        let leave = min(ix.y, min(iy.y, iz.y));
        if enter <= 0.0 || leave <= enter || enter >= far_m {
            continue;
        }
        // How deep the middle of the chord sits inside the walls and eave. It
        // shrinks to zero at every silhouette, also for rays parallel to a wall,
        // but not at a corner between two visible walls. The buried footing is
        // no silhouette.
        let inner = origin + ray * (0.5 * (enter + leave));
        let side = min(inner.xz - b_xz.xy, b_xz.zw - inner.xz);
        let inset = min(min(side.x, side.y), b_y.y - inner.y);
        let feather = FACADE_EDGE_M + FACADE_SPREAD * rough * rough * enter;
        let cover = smoothstep(0.0, feather, inset) * (1.0 - smoothstep(FACADE_FADE_M.x, FACADE_FADE_M.y, enter));
        let foot = mix(FACADE_FOOT_SHADE, 1.0, smoothstep(0.0, FACADE_FOOT_M, ray.y * enter));
        let tint = select(FACADE_PLASTER, FACADE_BRICK, origin.y + ray.y * enter < b_y.z);
        let wall = vec4<f32>(tint * foot, 1.0) * cover;
        // Glass is only in the +Z face.
        let front = ray.z < 0.0 && enter <= iz.x;
        let hit = PaneHit(b, select(0.0, cover, front));
        if enter < near_m {
            far = near;
            far_m = near_m;
            far_hit = near_hit;
            near = wall;
            near_m = enter;
            near_hit = hit;
        } else {
            far = wall;
            far_m = enter;
            far_hit = hit;
        }
    }
    let walls = near + far * (1.0 - near.a);
    let emission = masonry.pane_glow.rgb;
    let peak = max(emission.r, max(emission.g, emission.b));
    if peak <= 0.0 {
        return Mirrored(walls, vec3<f32>(0.0));
    }
    let lit = pane_hit(origin, ray, rough, near_hit, near_m)
        + pane_hit(origin, ray, rough, far_hit, far_m) * (1.0 - near.a);
    return Mirrored(walls, emission * (min(PANE_GLOW_CAP / peak, 1.0) * lit));
}

// Bevy lights a white surface facing the noon sun to 4.9 at the default
// exposure. The painted world and the characters sit near 1.2.
const EXPOSURE_MATCH = 0.25;
const SKY_FILL = vec3<f32>(0.27, 0.33, 0.42);
const GROUND_FILL = vec3<f32>(0.11, 0.11, 0.115);
// Cool Victorian noir blue-slate fills engaged at dusk and night.
const NOIR_SKY_FILL = vec3<f32>(0.16, 0.24, 0.38);
const NOIR_GROUND_FILL = vec3<f32>(0.045, 0.06, 0.105);
const NOIR_REFLECT_TINT = vec3<f32>(0.78, 0.88, 1.08);
// Rings are smaller than a pixel beyond this distance in metres.
const RING_FADE_M = vec2<f32>(7.0, 16.0);
// Matches street::CROWN_CAMBER_M on the unit-scale carriageway.
const CROWN_CAMBER_M = 0.025;
const WET_F0 = 0.02;
const PUDDLE_ROUGHNESS = 0.055;
const RIPPLE_WET_MIN = 0.25;
const RIPPLE_STRENGTH = 0.24;

// Widens a highlight by the normal's spread across the pixel, so wet stones
// and slate edges do not sparkle as the camera pans.
fn steadied(n: vec3<f32>, perceptual: f32) -> f32 {
    let dx = dpdx(n);
    let dy = dpdy(n);
    let spread = 0.25 * (dot(dx, dx) + dot(dy, dy));
    let alpha = perceptual * perceptual;
    let widened = saturate(alpha * alpha + min(2.0 * spread, 0.18));
    let safe_w = max(widened, 0.0);
    return sqrt(max(sqrt(safe_w), 0.0));
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    var aligned = in;
    @if(VERTEX_UVS_A && VERTEX_TANGENTS) {
        if masonry.pooling > 0.9 && masonry.plaza.w > 0.0 {
            let cobble = align_cobble_uv(in.world_position.xz, in.uv, in.world_tangent, masonry.plaza);
            let period = cobble_plaza_tiles(masonry.plaza.w) * COBBLE_TILE_M;
            aligned.uv = vec2<f32>(unbroken_u(cobble.uv.x, period), cobble.uv.y);
            aligned.world_tangent = cobble.tangent;
        }
    }
    var surface = pbr_input_from_standard_material(aligned, is_front);
    let p = in.world_position.xyz;
    let v = surface.V;
    let distance_m = length(view.world_position - p);
    let face = safe_normalize(in.world_normal, vec3<f32>(0.0, 1.0, 0.0));
    let level = smoothstep(0.7, 0.95, face.y);
    // All mapped finishes use UV0 and the same ORM for both Bevy slots.
    // A moving SSAO silhouette must never change the shape of a puddle.
    var orm_occlusion = 1.0;
    @if(VERTEX_UVS_A) {
        let orm_uv = (surface.material.uv_transform * vec3<f32>(aligned.uv, 1.0)).xy;
        orm_occlusion = textureSampleBias(occlusion_texture, occlusion_sampler, orm_uv, view.mip_bias).r;
    }

    // Broad patches break up the repeat of the sheets.
    let patches = wash(p.xz * 0.43 + p.y * 0.31);
    var albedo = surface.material.base_color.rgb * (0.84 + 0.32 * patches);

    // Rain soaks into stone, pools in mortar joints first, then floods low basins.
    // Roofs keep the ground and ledges under them dry. Walls keep their film.
    var rain_reach = 1.0;
    if masonry.wet > 0.0 && level > 0.0 {
        rain_reach = rain_exposure(p);
    }
    let open_sky = mix(1.0, rain_reach, level);
    let film = masonry.wet * open_sky * mix(0.45, 1.0, smoothstep(-0.2, 0.7, face.y));
    var puddle = 0.0;
    var ring = vec2<f32>(0.0);
    var near_cobble = 0.0;
    if masonry.wet > 0.0 && masonry.pooling > 0.0 && level > 0.0 {
        let near = 1.0 - smoothstep(RING_FADE_M.x, RING_FADE_M.y, distance_m);
        near_cobble = select(0.0, near, masonry.pooling > 0.9);
        let mortar = 1.0 - orm_occlusion;
        let mid = wash(p.xz * 1.9);
        let wet_ramp = smoothstep(0.0, 0.55, masonry.wet);
        // Keep the old union for stone and distant paving only.
        if near_cobble < 1.0 {
            let micro = wash(p.xz * 5.2);
            let low = patches + 0.28 * mid + 0.16 * micro + 0.48 * mortar;
            let mortar_pool = smoothstep(0.22, 0.58, mortar) * smoothstep(0.12, 0.65, masonry.wet);
            let basin_pool = smoothstep(0.58, 0.88, low + 0.36 * (masonry.wet - 0.65)) * wet_ramp;
            puddle = masonry.pooling * level * (1.0 - (1.0 - basin_pool) * (1.0 - 0.72 * mortar_pool));
        }
        if near_cobble > 0.0 {
            // Original across-road metres and tangent, before plaza alignment.
            // A parabolic crown falls by |x * dy/dx| / 2. Flat crossings give zero.
            var gutter = 0.0;
            @if(VERTEX_UVS_A && VERTEX_TANGENTS) {
                let fall_m = 0.5 * abs(in.uv.x * in.world_tangent.y) / max(length(in.world_tangent.xz), 1e-5);
                gutter = smoothstep(0.25, 0.90, saturate(fall_m / CROWN_CAMBER_M));
            }
            // Joints and gutters lower one common waterline across adjacent setts.
            let joint = smoothstep(0.08, 0.44, mortar);
            let head = 0.80 * patches + 0.20 * mid + 0.30 * joint + 0.32 * gutter + 0.30 * masonry.wet - 0.78;
            let pooled = masonry.pooling * level * wet_ramp * smoothstep(-0.07, 0.07, head);
            puddle = mix(puddle, pooled, near_cobble);
        }
        puddle *= open_sky;
        // Rings need rain falling now, clear of every drip line.
        let ripple_weight = RIPPLE_STRENGTH * near * puddle * smoothstep(RIPPLE_WET_MIN, 0.85, masonry.wet)
            * masonry.rain * step(0.999, rain_reach);
        if ripple_weight > 0.001 {
            ring = rings(p.xz, globals.time) * ripple_weight;
        }
    }
    albedo *= 1.0 - masonry.porosity * film * mix(0.36, 0.52, puddle);
    let water = safe_normalize(face + vec3<f32>(ring.x, 0.0, ring.y), face);
    let n = safe_normalize(mix(surface.N, water, 0.95 * puddle), face);
    var rough = surface.material.perceptual_roughness;
    rough = mix(rough, max(0.18, rough * 0.48), film);
    rough = mix(rough, mix(0.18, PUDDLE_ROUGHNESS, puddle), puddle);
    rough = steadied(n, max(rough, PUDDLE_ROUGHNESS));

    surface.N = n;
    surface.material.base_color = vec4<f32>(albedo, 1.0);
    surface.material.perceptual_roughness = rough;
    let metal = surface.material.metallic;
    let body = albedo * (1.0 - metal);
    let f0 = mix(mix(vec3<f32>(0.035), vec3<f32>(WET_F0), puddle), albedo, metal);
    let facing = max(dot(n, v), 0.02);

    // Bevy applies this factor to every shadow-mapped directional light.
    // Dry stone still receives sun. Only use the first light to cull when
    // it is the sole sun, and test the same mapped normal as the BRDF.
    @if(CONTACT_SHADOWS && DEPTH_PREPASS) {
        if lights.n_directional_lights > 0u && (surface.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u
            && surface.directional_shadow_factor > 0.0 && contact_shadows_settings.length > 0.0 {
            let sun = lights.directional_lights[0].direction_to_light;
            let mapped = (lights.directional_lights[0].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u;
            let lit_side = dot(n, sun) > 0.0 && any(lights.directional_lights[0].color.rgb > vec3<f32>(0.0));
            if lights.n_directional_lights > 1u || (mapped && lit_side) {
                surface.directional_shadow_factor *= touching(p, sun);
            }
        }
    }
    var lit = apply_pbr_lighting(surface).rgb;

    // Single clustered-lamp pass: strip wall-occluded PBR point-light bleed from
    // `apply_pbr_lighting` and accumulate occluded post-grade amber pools/gleam.
    let view_z = (view.view_from_world * vec4<f32>(p, 1.0)).z;
    let cluster_index = clusters::view_fragment_cluster_index(in.position.xy, view_z, false);
    let span = clusters::unpack_clusterable_object_index_ranges(cluster_index);
    var lamps = Lamplight(vec3<f32>(0.0), vec3<f32>(0.0));
    var occluded_pbr = vec3<f32>(0.0);
    var pbr_ready = false;
    var pbr_input: LightingInput;
    let lamp_rough = max(rough * rough, 0.012);
    var streak = NO_STREAK;
    if near_cobble > 0.0 && puddle > 0.0 && rough < 0.38 {
        let projected = v - n * dot(n, v);
        let oblique = smoothstep(0.015, 0.15, dot(projected, projected));
        let stretch = 1.0 + 0.60 * puddle * near_cobble * oblique * (1.0 - smoothstep(0.18, 0.38, rough));
        streak = LampStreak(safe_normalize(projected, vec3<f32>(0.0)), stretch);
    }
    for (var i = span.first_point_light_index_offset; i < span.first_spot_light_index_offset; i++) {
        let light_id = clusters::get_clusterable_object_id(i);
        let lamp = clustered_lights.data[light_id];
        let delta = lamp.position_radius.xyz - p;
        let d2 = max(dot(delta, delta), 0.001);
        if !lamp_in_range(d2, lamp.color_inverse_square_range) {
            continue;
        }
        // A lamp wholly behind the surface adds neither pool nor gleam. Bevy's
        // specular aims at the nearest point of the lamp's sphere, so its light
        // is only surely zero once the whole sphere is behind too.
        if dot(n, delta) <= -lamp.position_radius.w
            && 0.22 + 0.78 * dot(n, delta * inverseSqrt(d2)) <= 0.0 {
            continue;
        }
        let vis = lamp_wall_visibility(p, face, lamp.position_radius.xyz);
        if vis < 0.999 {
            if !pbr_ready {
                let n_dot_v = max(dot(n, v), 0.0001);
                pbr_input.layers[LAYER_BASE].NdotV = n_dot_v;
                pbr_input.layers[LAYER_BASE].N = n;
                pbr_input.layers[LAYER_BASE].R = reflect(-v, n);
                pbr_input.layers[LAYER_BASE].perceptual_roughness = rough;
                pbr_input.layers[LAYER_BASE].roughness = perceptualRoughnessToRoughness(rough);
                pbr_input.P = p;
                pbr_input.V = v;
                pbr_input.diffuse_color = calculate_diffuse_color(
                    albedo,
                    metal,
                    surface.material.specular_transmission,
                    surface.material.diffuse_transmission,
                );
                pbr_input.metallic = metal;
                pbr_input.F0_dielectric = calculate_F0_dielectric(surface.material.reflectance);
                pbr_input.F0_metallic = albedo;
                pbr_input.F_ab = F_AB(rough, n_dot_v);
                pbr_ready = true;
            }
            occluded_pbr += point_light(light_id, &pbr_input, true, true) * (1.0 - vis);
        }
        if vis > 0.001 {
            let contrib = lamp_eval(
                delta,
                d2,
                lamp.color_inverse_square_range,
                n,
                v,
                f0,
                lamp_rough,
                facing,
                vis,
                streak,
            );
            lamps.pool += contrib.pool;
            lamps.gleam += contrib.gleam;
        }
    }
    lamps.gleam = clamp_gleam(lamps.gleam);
    lit = max(lit - view.exposure * occluded_pbr, vec3<f32>(0.0)) * EXPOSURE_MATCH;

    // Diffuse light takes the sheet and SSAO. Reflections take the sheet alone,
    // so a moving silhouette never dims a wet highlight or the mirrored sky.
    let shelter = saturate(surface.diffuse_occlusion.r);
    let sky_light = hour();
    let sky_fill = mix(SKY_FILL, NOIR_SKY_FILL, masonry.nocturne);
    let ground_fill = mix(GROUND_FILL, NOIR_GROUND_FILL, masonry.nocturne);
    let fill = mix(ground_fill, sky_fill, 0.5 + 0.5 * n.y);
    let shadow_depth = mix(1.0, 0.72 + 0.28 * shelter, masonry.nocturne);
    lit += body * fill * sky_light * surface.diffuse_occlusion * shadow_depth;

    // The street mirrors the open sky. Houses hide it near the horizon.
    let ray = reflect(-v, n);
    var open = mix(0.25, 1.0, smoothstep(0.03, 0.5, ray.y)) * smoothstep(-0.25, 0.05, ray.y);
    // Smooth pooled setts near the camera mirror the houses in place of the sky.
    var houses = vec4<f32>(0.0);
    var panes = vec3<f32>(0.0);
    let polish = near_cobble * puddle * smoothstep(0.0, 0.05, ray.y)
               * (1.0 - smoothstep(FACADE_ROUGH_FADE.x, FACADE_ROUGH_FADE.y, rough));
    if polish > 0.001 {
        let seen = facade_mirror(p, ray, rough);
        houses = seen.walls * polish;
        panes = seen.glow * polish;
        open *= 1.0 - houses.a;
    }
    let mirror = heavens(
        safe_normalize(vec3<f32>(ray.x, max(ray.y, 0.0), ray.z), vec3<f32>(0.0, 1.0, 0.0)),
        rough,
    );
    let reflect_tint = mix(vec3<f32>(1.0), NOIR_REFLECT_TINT, masonry.nocturne * puddle);
    let env_brdf = EnvBRDFApprox(f0, F_AB(rough, facing));
    lit += mirror * sky_light * reflect_tint * env_brdf
         * (open * mix(orm_occlusion, 1.0, 0.75 * puddle));
    if houses.a > 0.0 {
        // An upright wall sees half sky and half street.
        lit += houses.rgb * mix(ground_fill, sky_fill, 0.5) * sky_light
             * env_brdf * mix(orm_occlusion, 1.0, 0.75 * puddle);
    }

    // Lamps glow whatever the sun does, so they come after the grade.
    lit = graded(lit, distance_m, masonry.air);
    // Windows glow like the lamps, so their image also follows the grade.
    lit += panes * env_brdf * mix(orm_occlusion, 1.0, 0.75 * puddle);
    let lamp_gain = mix(1.0, 1.18, masonry.nocturne);
    let wet_sheen = max(puddle, 0.70 * film * level * masonry.pooling);
    lit += lamps.pool * (body * 0.95 + 0.010) * lamp_gain * mix(1.0, shelter, 0.55)
         + lamps.gleam * lamp_gain * mix(orm_occlusion, 2.2, wet_sheen);
    @if(VISIBILITY_RANGE_DITHER) {
        if faded(in.position.xy, in.visibility_range_dither) {
            discard;
        }
    }
    return vec4<f32>(haze(lit, distance_m, masonry.air), 1.0);
}
