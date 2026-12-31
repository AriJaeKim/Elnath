// Lamp light on stone, metal and water. It keeps the falloff of `lantern` in
// lantern.wgsl and adds the highlight that slides over a wet street.
struct Lamplight {
    // Irradiance over pi, before the surface colour.
    pool: vec3<f32>,
    // Reflected light, ready to add.
    gleam: vec3<f32>,
}

// Radius of the lit glass in metres, which rounds the sharpest highlights.
const LAMP_GLASS_M = 0.14;
// Distance softening (m^2) and radiance scale for Victorian gaslamp pools.
const LAMP_CORE_D2_M2 = 1.35;
const LAMP_POOL_GAIN = 0.009;
// Gaslamp pools shift from bright golden-amber under the lantern to deep amber
// at the rim, contrasting against cool blue-slate noir shadows.
const LAMP_CORE_TINT = vec3<f32>(1.06, 0.98, 0.86);
const LAMP_RIM_TINT = vec3<f32>(1.14, 0.76, 0.42);
const GLEAM_LIMIT = 7.5;
// Soft compression knee preserving warm amber hue ratios instead of channel-wise
// clipping toward lemon-yellow at high gaslamp gleam intensity.
const GLEAM_KNEE = 4.5;

fn clamp_gleam(c: vec3<f32>) -> vec3<f32> {
    let clean = max(c, vec3<f32>(0.0));
    let peak = max(max(clean.r, clean.g), clean.b);
    if peak <= GLEAM_KNEE {
        return clean;
    }
    let headroom = max(GLEAM_LIMIT - GLEAM_KNEE, 1e-5);
    let excess = peak - GLEAM_KNEE;
    let compressed = GLEAM_KNEE + headroom * (excess / (headroom + excess));
    return (clean / max(peak, 1e-5)) * compressed;
}
// Normal push (m) so exterior wall fragments do not self-shadow against their own AABB.
const WALL_SURFACE_BIAS_M = 0.03;
// Max perpendicular depth (m) inside a building wall AABB for shallow street-facing window/door recesses.
const WALL_RECESS_ALLOW_M = 0.55;
// Soft penumbra width (m) across solid wall-corner shadow boundaries.
const WALL_PENUMBRA_M = 0.08;

fn slab_interval(origin: f32, delta: f32, bmin: f32, bmax: f32) -> vec2<f32> {
    if abs(delta) < 1e-6 {
        if origin < bmin || origin > bmax {
            return vec2<f32>(2.0, -2.0);
        }
        return vec2<f32>(-1e6, 1e6);
    }
    let inv = 1.0 / delta;
    let t0 = (bmin - origin) * inv;
    let t1 = (bmax - origin) * inv;
    return vec2<f32>(min(t0, t1), max(t0, t1));
}

// Analytical visibility in [0, 1] of segment origin -> origin + seg against one
// opaque building wall AABB (min_x, min_z, max_x, max_z) and (min_y, max_y).
fn wall_blocker_visibility(
    origin: vec3<f32>,
    seg: vec3<f32>,
    seg_len: f32,
    b_xz: vec4<f32>,
    b_y: vec2<f32>,
) -> f32 {
    let ix = slab_interval(origin.x, seg.x, b_xz.x, b_xz.z);
    let iy = slab_interval(origin.y, seg.y, b_y.x, b_y.y);
    let iz = slab_interval(origin.z, seg.z, b_xz.y, b_xz.w);
    let t_enter = max(ix.x, max(iy.x, iz.x));
    let t_exit = min(ix.y, min(iy.y, iz.y));
    let t0 = max(t_enter, 0.0);
    let t1 = min(t_exit, 1.0);
    if t1 <= t0 {
        return 1.0;
    }
    let span = t1 - t0;
    let pen_m = span * seg_len;
    if t_enter <= 0.0 {
        // Project ray travel onto the exit wall's outward normal so shallow
        // street-facing window/door recesses do not self-occlude at oblique angles.
        var depth_m = pen_m;
        if t_exit <= 1.0 {
            if ix.y <= iy.y && ix.y <= iz.y {
                depth_m = abs(seg.x) * span;
            } else if iz.y <= iy.y {
                depth_m = abs(seg.z) * span;
            } else {
                depth_m = abs(seg.y) * span;
            }
        }
        return 1.0 - smoothstep(WALL_RECESS_ALLOW_M, WALL_RECESS_ALLOW_M + WALL_PENUMBRA_M, depth_m);
    }
    return 1.0 - smoothstep(0.0, WALL_PENUMBRA_M, pen_m);
}

// Reject unlit and out-of-range lamps before wall tests or normalization.
fn lamp_in_range(d2: f32, lamp_color_inv_sq: vec4<f32>) -> bool {
    return d2 * lamp_color_inv_sq.w < 1.0 && any(lamp_color_inv_sq.rgb != vec3<f32>(0.0));
}

struct LampStreak {
    along: vec3<f32>,
    stretch: f32,
}
const NO_STREAK = LampStreak(vec3<f32>(0.0), 1.0);

// Quotient of stretched and circular GGX distributions. The lower bound
// uses (T.H)^2 <= 1 - (N.H)^2 to keep the grazing tail finite.
fn streak_ratio(alpha: f32, nh: f32, th: f32, stretch: f32) -> f32 {
    let rho = alpha / min(alpha * stretch, 1.0);
    let sin2 = 1.0 - nh * nh;
    let axial = (alpha * nh) * (alpha * nh);
    let q = sin2 + axial;
    let denom = max(q - (1.0 - rho * rho) * th * th, axial + rho * rho * sin2);
    let relative = q / max(denom, 1e-8);
    return rho * relative * relative;
}

fn lamp_eval(
    delta: vec3<f32>,
    d2: f32,
    lamp_color_inv_sq: vec4<f32>,
    n: vec3<f32>,
    v: vec3<f32>,
    f0: vec3<f32>,
    roughness: f32,
    facing: f32,
    visibility: f32,
    streak: LampStreak,
) -> Lamplight {
    let inv_d = inverseSqrt(d2);
    let l = delta * inv_d;
    let slope = dot(n, l);
    // The wrapped pool extends past the tangent. At its zero crossing the
    // gleam is also zero. Bevy's finite-radius PBR correction is separate.
    let pool_weight = 0.22 + 0.78 * slope;
    if pool_weight <= 0.0 {
        return Lamplight(vec3<f32>(0.0), vec3<f32>(0.0));
    }
    let falloff = max(0.0, 1.0 - d2 * lamp_color_inv_sq.w);
    let warmth = mix(LAMP_RIM_TINT, LAMP_CORE_TINT, smoothstep(0.0, 0.65, falloff));
    let glow = lamp_color_inv_sq.rgb * warmth
             * (LAMP_POOL_GAIN * visibility * falloff * falloff / (LAMP_CORE_D2_M2 + d2));
    let pool = glow * pool_weight;
    var gleam = vec3<f32>(0.0);
    if slope > 0.0 {
        let h = safe_normalize(l + v, n);
        let alpha = clamp(roughness + 0.45 * LAMP_GLASS_M * inv_d, 0.001, 1.0);
        let nh = saturate(dot(n, h));
        let lobe = D_GGX(alpha, nh) * V_SmithGGXCorrelated(alpha, facing, slope);
        gleam = glow * 3.1415927 * slope * lobe * F_Schlick_vec(f0, 1.0, saturate(dot(v, h)));
        if streak.stretch > 1.0 {
            gleam *= streak_ratio(alpha, nh, dot(streak.along, h), streak.stretch);
        }
    }
    return Lamplight(pool, gleam);
}

fn lamplight(pixel: vec2<f32>, point: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
             f0: vec3<f32>, roughness: f32) -> Lamplight {
    let z = (view.view_from_world * vec4<f32>(point, 1.0)).z;
    let index = clusters::view_fragment_cluster_index(pixel, z, false);
    let span = clusters::unpack_clusterable_object_index_ranges(index);
    let facing = max(dot(n, v), 0.02);
    var light = Lamplight(vec3<f32>(0.0), vec3<f32>(0.0));
    for (var i = span.first_point_light_index_offset; i < span.first_spot_light_index_offset; i++) {
        let lamp = clustered_lights.data[clusters::get_clusterable_object_id(i)];
        let delta = lamp.position_radius.xyz - point;
        let d2 = max(dot(delta, delta), 0.001);
        if !lamp_in_range(d2, lamp.color_inverse_square_range) {
            continue;
        }
        let contrib = lamp_eval(
            delta,
            d2,
            lamp.color_inverse_square_range,
            n,
            v,
            f0,
            roughness,
            facing,
            1.0,
            NO_STREAK,
        );
        light.pool += contrib.pool;
        light.gleam += contrib.gleam;
    }
    light.gleam = clamp_gleam(light.gleam);
    return light;
}

// Share of the sun that reaches a point past whatever stands right beside it.
// Bevy's own trace redraws its noise every frame for a temporal filter this
// camera does not run, so its edges shimmer. This one holds still.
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

// A safeguard only: Bevy's `globals.time` already wraps at this period, so this
// changes nothing unless that wrap is lengthened.
const RING_WRAP_S = 3600.0;

// Bounds the ring clock so f32 keeps stepping it smoothly.
fn wrap_time(time: f32) -> f32 {
    return time - floor(time / RING_WRAP_S) * RING_WRAP_S;
}

// Slope of rain rings on standing water, in metres of world XZ.
fn rings(p: vec2<f32>, time: f32) -> vec2<f32> {
    var slope = vec2<f32>(0.0);
    for (var i = 0; i < 2; i++) {
        let layer = f32(i);
        let q = p * (3.4 + 1.7 * layer) + 11.3 * layer;
        let cell = floor(q);
        let seed = hash(cell + 3.7 * layer);
        let beat = wrap_time(time) * (0.9 + 0.5 * seed) + seed * 7.0;
        let turn = floor(beat);
        let age = beat - turn;
        let drop = 0.3 + 0.4 * vec2<f32>(hash(cell + turn), hash(cell.yx - turn));
        let out = q - cell - drop;
        let reach = length(out);
        let front = reach - 0.3 * age;
        let envelope = smoothstep(0.0, 0.08, age) * (1.0 - age) * (1.0 - age);
        // A ring fades out before its centre and before it can leave its cell.
        let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.30, reach));
        let ring = sin(front * 60.0) * exp(-900.0 * front * front) * envelope * window;
        slope += out / max(reach, 0.01) * ring;
    }
    return slope;
}
