// Prepass-excluded stylized water optics, dual-layer Voronoi shore caustics,
// and wrap-diffuse snow subsurface scattering (Wave P3-D / P53).
//
// Matches `WaterOptics` (`#[repr(C, align(16))]`, 96 bytes) in `water.rs`.
// Assumes finite sanitized `WaterOptics` uniforms (enforced on CPU via
// `WaterOptics::sanitized()` / `WaterOpticsBuilder`) and bounded world
// coordinates; clamps finite inputs and scales vectors by `max_abs` before
// squaring to prevent overflow, division-by-zero, and pow/sqrt edge hazards.
//
// `insert_shader` in water.rs joins mist.wgsl to this file for `mist`.

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::{fog, globals, lights, view},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    shadows::fetch_directional_shadow,
};

struct WaterOptics {
    // RGB Beer-Lambert extinction (1/m); W = shallow-shore foam band width (m).
    extinction_and_foam: vec4<f32>,
    // RGB shallow linear tint; W = Schlick F0 reflectance (default 0.02).
    shallow_tint_and_f0: vec4<f32>,
    // RGB deep linear tint; W = caustic intensity scale.
    deep_tint_and_caustics: vec4<f32>,
    // X = ripple amplitude, Y = ripple frequency (rad/m), Z = ripple speed (rad/s), W = rain [0, 1].
    ripple_and_rain: vec4<f32>,
    // X = night factor [0, 1], Y = caustic depth fade (m), Z = snow SSS wrap [0, 1], W = snow coverage [0, 1].
    climate_and_snow: vec4<f32>,
    // RGB snow subsurface scattering tint (linear); W = minimum water alpha [0, 1].
    snow_sss_and_alpha: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> water: WaterOptics;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var floor_albedo: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var floor_sampler: sampler;

const SLATE_TILE_M = 2.4;
const SLATE_MEAN = vec3<f32>(0.067, 0.077, 0.095);
const MAX_FLOOR_SHIFT_M = 0.06;
const AIR_TO_WATER = 0.75;

const MIN_DENOM: f32 = 1e-5;
const TAU: f32 = 6.28318530718;
const TIME_WRAP_PERIOD_S: f32 = 4096.0;
const MAX_WRAP_INPUT: f32 = 1.0e9;
const MAX_DEPTH_M: f32 = 1000.0;
const MAX_EXTINCTION: f32 = 20.0;
const MAX_TINT_CHANNEL: f32 = 4.0;
const MAX_RIPPLE_AMP: f32 = 0.5;
const MAX_RIPPLE_FREQ_RAD_M: f32 = 64.0;
const MAX_RIPPLE_SPEED_RAD_S: f32 = 64.0;
const MAX_CAUSTIC_SCALE: f32 = 4.0;

// Sun and moon glitter. The spreads are in wave slope, longer along the light's
// azimuth than across it. The light's lux, against a clear midday, carries the
// hour and the overcast.
const GLITTER_SIGMA_ALONG: f32 = 0.11;
const GLITTER_SIGMA_CROSS: f32 = 0.045;
const GLITTER_PEAK: f32 = 1.5;
const GLITTER_FRESNEL_GAIN: f32 = 40.0;
const GLITTER_RAIN_ATTEN: f32 = 0.85;
const GLITTER_MAX_VARIANCE: f32 = 0.25;
const GLITTER_HORIZON_FADE: f32 = 0.08;
const GLITTER_REFERENCE_LUX: f32 = 15500.0;

// Non-orthogonal exact unit wave directions (3-4-5 and 7-24-25 Pythagorean triples)
// to produce organic crossing interference without grid alignment.
const RIPPLE_DIR_1: vec2<f32> = vec2<f32>(0.8, 0.6);
const RIPPLE_DIR_2: vec2<f32> = vec2<f32>(-0.28, 0.96);
const RIPPLE_OCTAVE_2_WEIGHT: f32 = 0.55;
const RIPPLE_OCTAVE_2_FREQ: f32 = 1.73;
const RIPPLE_OCTAVE_2_SPEED: f32 = -1.37;
const RIPPLE_RAIN_BOOST: f32 = 0.35;

// Raindrop rings: two grids of one drop per cell, lengths in cells. A ring is
// gone 0.3 cells from its drop, which is never nearer than that to an edge, so
// cells meet without seams. Whole-number cells per metre keep the world wrap.
const RING_CELLS_A: f32 = 3.0;
const RING_CELLS_B: f32 = 5.0;
const RING_GROWTH: f32 = 0.24;
const RING_WAVE: f32 = 40.0;
const RING_TIGHTNESS: f32 = 600.0;
const RING_SLOPE: f32 = 0.3;
// A grid fades out as one pixel spans this much of a cell.
const RING_AA_START: f32 = 0.03;
const RING_AA_END: f32 = 0.08;

const CAUSTIC_SCALE_A: f32 = 0.85;
const CAUSTIC_SCALE_B: f32 = 1.31;
const CAUSTIC_SPEED_A: vec2<f32> = vec2<f32>(0.14, 0.09);
const CAUSTIC_SPEED_B: vec2<f32> = vec2<f32>(-0.11, 0.16);
const CAUSTIC_EDGE_WIDTH: f32 = 0.32;
const CAUSTIC_SHARPNESS: f32 = 2.6;
const CAUSTIC_RAIN_ATTEN: f32 = 0.70;
const CAUSTIC_NIGHT_ATTEN: f32 = 0.85;

const FOAM_COLOR: vec3<f32> = vec3<f32>(0.82, 0.88, 0.92);
const SKY_ZENITH_COLOR: vec3<f32> = vec3<f32>(0.24, 0.38, 0.56);
const SKY_HORIZON_COLOR: vec3<f32> = vec3<f32>(0.62, 0.72, 0.82);

// The hour and haze of world.wgsl, line for line; water.rs checks the copy.
// That file has its own `safe_normalize`, so it cannot be joined to this one.
const NOON_FOG = vec3<f32>(0.54, 0.79, 1.0);
const HAZE_CHROMA = 0.5;
const HAZE_LEVEL = 0.8;
// Share of the hour that lit surfaces take on, as on terrain and impostors.
const HOUR_SHARE: f32 = 0.85;

fn slate(color: vec3<f32>) -> vec3<f32> {
    let grey = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    return mix(vec3<f32>(grey), color, HAZE_CHROMA);
}

fn hour() -> vec3<f32> {
    return slate(fog.base_color.rgb) / slate(NOON_FOG);
}

// Scales by `max_abs` before squaring so large finite inputs cannot overflow
// `dot(v, v)` prior to normalization; assumes finite inputs.
fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let abs_v = abs(v);
    let max_abs = max(max(abs_v.x, abs_v.y), abs_v.z);
    if max_abs <= MIN_DENOM {
        return fallback;
    }
    let scaled = v / max_abs;
    let len_sq = dot(scaled, scaled);
    if len_sq <= MIN_DENOM * MIN_DENOM {
        return fallback;
    }
    return scaled / sqrt(max(len_sq, MIN_DENOM * MIN_DENOM));
}

// Clamps finite value and period into bounded ranges so `value / p` and
// `floor(value / p) * p` never overflow; assumes finite inputs.
fn wrap_period(value: f32, period: f32) -> f32 {
    let p = clamp(period, MIN_DENOM, MAX_WRAP_INPUT);
    let v = clamp(value, -MAX_WRAP_INPUT, MAX_WRAP_INPUT);
    return clamp(v - floor(v / p) * p, 0.0, p);
}

fn wrap_time(time_s: f32) -> f32 {
    return wrap_period(time_s, TIME_WRAP_PERIOD_S);
}

fn wrap_world_xz(world_xz: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(
        wrap_period(world_xz.x, TIME_WRAP_PERIOD_S),
        wrap_period(world_xz.y, TIME_WRAP_PERIOD_S),
    );
}

// Beer-Lambert optical transmittance: exp(-depth_m * extinction_rgb).
fn beer_lambert_transmittance(depth_m: f32, extinction_rgb: vec3<f32>) -> vec3<f32> {
    let d = clamp(depth_m, 0.0, MAX_DEPTH_M);
    let ext = clamp(extinction_rgb, vec3<f32>(0.0), vec3<f32>(MAX_EXTINCTION));
    return exp(-d * ext);
}

// Smooth shallow-shore foam mask active for 0 <= depth_m < foam_band_m.
fn shore_foam_mask(depth_m: f32, foam_band_m: f32) -> f32 {
    if foam_band_m <= MIN_DENOM {
        return 0.0;
    }
    let band = clamp(foam_band_m, MIN_DENOM, MAX_DEPTH_M);
    let d = clamp(depth_m, 0.0, MAX_DEPTH_M);
    if d >= band {
        return 0.0;
    }
    let t = clamp(d / band, 0.0, 1.0);
    return 1.0 - (t * t * (3.0 - 2.0 * t));
}

// Schlick Fresnel approximation using multiplication (zero pow-edge hazards).
fn schlick_fresnel(cos_theta: f32, f0: f32) -> f32 {
    let c = clamp(cos_theta, 0.0, 1.0);
    let base = clamp(f0, 0.0, 1.0);
    let m = 1.0 - c;
    let m2 = m * m;
    let m5 = m2 * m2 * m;
    return base + (1.0 - base) * m5;
}

// Gerstner-free 2-octave animated analytic normal ripples.
fn analytic_ripple_normal(
    world_xz: vec2<f32>,
    time_s: f32,
    amplitude: f32,
    freq_rad_m: f32,
    speed_rad_s: f32,
    rain: f32,
) -> vec3<f32> {
    let xz = wrap_world_xz(world_xz);
    let amp = clamp(amplitude, 0.0, MAX_RIPPLE_AMP) * (1.0 + RIPPLE_RAIN_BOOST * clamp(rain, 0.0, 1.0));
    let k1 = clamp(freq_rad_m, 0.0, MAX_RIPPLE_FREQ_RAD_M);
    let k2 = k1 * RIPPLE_OCTAVE_2_FREQ;
    let speed = clamp(speed_rad_s, -MAX_RIPPLE_SPEED_RAD_S, MAX_RIPPLE_SPEED_RAD_S);
    let t = wrap_time(time_s);
    let p1 = wrap_period(dot(xz, RIPPLE_DIR_1) * k1 + t * speed, TAU);
    let p2 = wrap_period(dot(xz, RIPPLE_DIR_2) * k2 + t * speed * RIPPLE_OCTAVE_2_SPEED, TAU);
    let c1 = cos(p1) * k1;
    let c2 = cos(p2) * k2 * RIPPLE_OCTAVE_2_WEIGHT;
    let dh_dx = amp * (RIPPLE_DIR_1.x * c1 + RIPPLE_DIR_2.x * c2);
    let dh_dz = amp * (RIPPLE_DIR_1.y * c1 + RIPPLE_DIR_2.y * c2);
    return safe_normalize(vec3<f32>(-dh_dx, 1.0, -dh_dz), vec3<f32>(0.0, 1.0, 0.0));
}

fn voronoi_hash2(cell: vec2<f32>) -> vec2<f32> {
    let q = vec2<f32>(
        dot(cell, vec2<f32>(127.1, 311.7)),
        dot(cell, vec2<f32>(269.5, 183.3)),
    );
    return fract(sin(q) * 43758.5453);
}

// Single-layer cellular Voronoi ridge distance (f2 - f1) for caustic filaments.
fn voronoi_edge(p: vec2<f32>) -> f32 {
    let base = floor(p);
    let f = fract(p);
    var d1_sq = 64.0;
    var d2_sq = 64.0;
    for (var oy = -1; oy <= 1; oy = oy + 1) {
        for (var ox = -1; ox <= 1; ox = ox + 1) {
            let neighbor = vec2<f32>(f32(ox), f32(oy));
            let jitter = 0.15 + 0.70 * voronoi_hash2(base + neighbor);
            let diff = neighbor + jitter - f;
            let dist_sq = dot(diff, diff);
            if dist_sq < d1_sq {
                d2_sq = d1_sq;
                d1_sq = dist_sq;
            } else if dist_sq < d2_sq {
                d2_sq = dist_sq;
            }
        }
    }
    // Both clamp and sqrt preserve order. Filament width uses linear distances.
    let d1 = sqrt(max(d1_sq, MIN_DENOM * MIN_DENOM));
    let d2 = sqrt(max(d2_sq, MIN_DENOM * MIN_DENOM));
    let edge = clamp(d2 - d1, 0.0, 1.0);
    return 1.0 - smoothstep(0.0, CAUSTIC_EDGE_WIDTH, edge);
}

// Height gradient (dh/dx, dh/dz) of expanding raindrop rings, zero when dry.
// `footprint_m` is the world length under one pixel.
fn rain_ring_slope(world_xz: vec2<f32>, time_s: f32, rain: f32, footprint_m: f32) -> vec2<f32> {
    let wet = clamp(rain, 0.0, 1.0);
    var slope = vec2<f32>(0.0);
    if wet <= 0.0 {
        return slope;
    }
    let xz = wrap_world_xz(world_xz);
    let t = wrap_time(time_s);
    for (var layer = 0; layer < 2; layer = layer + 1) {
        let l = f32(layer);
        let cells = select(RING_CELLS_A, RING_CELLS_B, layer == 1);
        let near = 1.0 - smoothstep(RING_AA_START, RING_AA_END, footprint_m * cells);
        if near <= 0.0 {
            continue;
        }
        let q = xz * cells + vec2<f32>(0.5 * l);
        let cell = floor(q);
        // Hash the cell's index within the world wrap, so both sides agree.
        let span = cells * TIME_WRAP_PERIOD_S;
        let id = vec2<f32>(wrap_period(cell.x, span), wrap_period(cell.y, span));
        let seed = voronoi_hash2(id + vec2<f32>(19.0 * l));
        let beat = t * (0.9 + 0.5 * seed.x) + seed.y * 7.0;
        let turn = floor(beat);
        let age = beat - turn;
        let drop = 0.3 + 0.4 * voronoi_hash2(id + vec2<f32>(wrap_period(turn, 61.0), 37.0 * l + 5.0));
        let offset = q - cell - drop;
        let reach = length(offset);
        let front = reach - RING_GROWTH * age;
        let envelope = smoothstep(0.0, 0.08, age) * (1.0 - age) * (1.0 - age);
        let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.3, reach));
        let wave = sin(front * RING_WAVE) * exp(-RING_TIGHTNESS * front * front);
        slope += offset / max(reach, MIN_DENOM) * (wave * envelope * window * near);
    }
    return slope * (RING_SLOPE * wet);
}

// Adds a height gradient to a surface normal. A flat gradient changes nothing.
fn tilted_normal(n: vec3<f32>, slope: vec2<f32>) -> vec3<f32> {
    if all(slope == vec2<f32>(0.0)) {
        return n;
    }
    let base = n.xz / max(n.y, 0.05);
    return safe_normalize(vec3<f32>(base.x - slope.x, 1.0, base.y - slope.y), n);
}

// Dual-layer Voronoi/interference shore caustics faded by depth, rain, and night.
fn shore_caustics(
    world_xz: vec2<f32>,
    time_s: f32,
    depth_m: f32,
    fade_depth_m: f32,
    caustic_scale: f32,
    rain: f32,
    night: f32,
) -> f32 {
    let t = wrap_time(time_s);
    let wrapped_xz = wrap_world_xz(world_xz);
    let layer_a = voronoi_edge(wrapped_xz * CAUSTIC_SCALE_A + CAUSTIC_SPEED_A * t);
    let layer_b = voronoi_edge(wrapped_xz * CAUSTIC_SCALE_B + CAUSTIC_SPEED_B * t);
    let raw = clamp(0.5 * (layer_a + layer_b) + 0.65 * layer_a * layer_b, 0.0, 1.0);
    let filament = pow(clamp(raw, 0.0, 1.0), CAUSTIC_SHARPNESS);

    let d = clamp(depth_m, 0.0, MAX_DEPTH_M);
    let fade_range = clamp(fade_depth_m, MIN_DENOM, MAX_DEPTH_M);
    let depth_t = clamp(d / fade_range, 0.0, 1.0);
    let depth_fade = 1.0 - (depth_t * depth_t * (3.0 - 2.0 * depth_t));

    let rain_fade = 1.0 - CAUSTIC_RAIN_ATTEN * clamp(rain, 0.0, 1.0);
    let night_fade = 1.0 - CAUSTIC_NIGHT_ATTEN * clamp(night, 0.0, 1.0);
    let scale = clamp(caustic_scale, 0.0, MAX_CAUSTIC_SCALE);
    return scale * filament * depth_fade * rain_fade * night_fade;
}

// Wrap-diffuse subsurface scattering tint for snowy banks and ice rime.
fn snow_sss_tint(
    normal: vec3<f32>,
    light_dir: vec3<f32>,
    view_dir: vec3<f32>,
    wrap: f32,
    sss_rgb: vec3<f32>,
    coverage: f32,
) -> vec3<f32> {
    let n = safe_normalize(normal, vec3<f32>(0.0, 1.0, 0.0));
    let l = safe_normalize(light_dir, vec3<f32>(0.0, 1.0, 0.0));
    let v = safe_normalize(view_dir, vec3<f32>(0.0, 1.0, 0.0));
    let w = clamp(wrap, 0.0, 1.0);
    let ndotl = dot(n, l);
    let wrap_diffuse = clamp((ndotl + w) / max(1.0 + w, MIN_DENOM), 0.0, 1.0);
    let terminator = 1.0 - clamp(ndotl, 0.0, 1.0);
    let back_dot = clamp(dot(v, -l) * 0.5 + 0.5, 0.0, 1.0);
    let back_scatter = back_dot * back_dot * back_dot * terminator;
    let scatter_weight = wrap_diffuse * 0.5 + wrap_diffuse * terminator + 0.35 * back_scatter;
    let tint = clamp(sss_rgb, vec3<f32>(0.0), vec3<f32>(MAX_TINT_CHANNEL));
    return tint * scatter_weight * clamp(coverage, 0.0, 1.0);
}

// Subtract the flat-interface ray so still water stays registered with
// the floor. Limit travel to half the optical depth (which vanishes at
// the rim), and to 6 cm even for a nearly horizontal ray.
fn floor_shift_m(n: vec3<f32>, v: vec3<f32>, depth_m: f32) -> vec2<f32> {
    let bent = refract(-v, n, AIR_TO_WATER);
    let flat = refract(-v, vec3<f32>(0.0, 1.0, 0.0), AIR_TO_WATER);
    let shift = depth_m * (bent.xz / max(-bent.y, 0.1) - flat.xz / max(-flat.y, 0.1));
    let cap_m = min(MAX_FLOOR_SHIFT_M, 0.5 * depth_m);
    return shift * min(1.0, cap_m / max(length(shift), MIN_DENOM));
}

// Share of the glitter peak a pixel reflects, in [0, 1]. `footprint` is the
// slope variance inside the pixel; it widens and dims the lobe so distant
// waves do not sparkle with aliasing.
fn sun_glitter(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, f0: f32, footprint: f32) -> f32 {
    let h = safe_normalize(v + l, vec3<f32>(0.0, 1.0, 0.0));
    // Slope of the facet that mirrors the light, against the wave's own.
    let delta = h.xz / max(h.y, 0.05) - n.xz / max(n.y, 0.05);
    let along = safe_normalize(vec3<f32>(l.x, 0.0, l.z), vec3<f32>(1.0, 0.0, 0.0)).xz;
    let a = dot(delta, along);
    let c = delta.y * along.x - delta.x * along.y;
    // An overhead light has no azimuth, so its lobe turns round.
    let sigma_a = mix(GLITTER_SIGMA_CROSS, GLITTER_SIGMA_ALONG, min(length(l.xz), 1.0));
    let extra = clamp(footprint, 0.0, GLITTER_MAX_VARIANCE);
    let var_a = sigma_a * sigma_a + extra;
    let var_c = GLITTER_SIGMA_CROSS * GLITTER_SIGMA_CROSS + extra;
    let lobe = exp(-0.5 * (a * a / var_a + c * c / var_c))
        * (sigma_a * GLITTER_SIGMA_CROSS / sqrt(max(var_a * var_c, MIN_DENOM * MIN_DENOM)));
    let fresnel = min(GLITTER_FRESNEL_GAIN * schlick_fresnel(dot(v, h), f0), 1.0);
    let horizon = smoothstep(0.0, GLITTER_HORIZON_FADE, l.y) * smoothstep(0.0, 0.02, v.y);
    return clamp(lobe * fresnel * horizon, 0.0, 1.0);
}

// Colour of a full glint: the light's hue, at most GLITTER_PEAK per channel.
fn glitter_light(sun_rgb: vec3<f32>, rain: f32, shadow: f32) -> vec3<f32> {
    let lux = max(max(sun_rgb.x, sun_rgb.y), sun_rgb.z);
    if lux <= MIN_DENOM {
        return vec3<f32>(0.0);
    }
    let hue = clamp(sun_rgb / lux, vec3<f32>(0.0), vec3<f32>(1.0));
    let energy = clamp(lux / GLITTER_REFERENCE_LUX, 0.0, 1.0)
        * (1.0 - GLITTER_RAIN_ATTEN * clamp(rain, 0.0, 1.0))
        * clamp(shadow, 0.0, 1.0);
    return hue * (GLITTER_PEAK * energy);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let world_pos = in.world_position.xyz;
    let view_dir = safe_normalize(view.world_position - world_pos, vec3<f32>(0.0, 1.0, 0.0));
    let sun_dir = safe_normalize(
        lights.directional_lights[0].direction_to_light,
        vec3<f32>(0.0, 1.0, 0.0),
    );

    var depth_m = 0.75;
    @if(VERTEX_COLORS) {
        depth_m = clamp(in.color.r, 0.0, MAX_DEPTH_M);
    }

    let rain = clamp(water.ripple_and_rain.w, 0.0, 1.0);
    let night = clamp(water.climate_and_snow.x, 0.0, 1.0);

    let pixel_m = fwidth(world_pos.xz);
    let ripple_n = tilted_normal(
        analytic_ripple_normal(
            world_pos.xz,
            globals.time,
            water.ripple_and_rain.x,
            water.ripple_and_rain.y,
            water.ripple_and_rain.z,
            rain,
        ),
        rain_ring_slope(world_pos.xz, globals.time, rain, max(pixel_m.x, pixel_m.y)),
    );
    let transmittance = beer_lambert_transmittance(depth_m, water.extinction_and_foam.xyz);
    let foam = shore_foam_mask(depth_m, water.extinction_and_foam.w);
    let cos_theta = clamp(dot(ripple_n, view_dir), 0.0, 1.0);
    let fresnel = schlick_fresnel(cos_theta, water.shallow_tint_and_f0.w);
    let caustic = shore_caustics(
        world_pos.xz,
        globals.time,
        depth_m,
        water.climate_and_snow.y,
        water.deep_tint_and_caustics.w,
        rain,
        night,
    );

    let shallow_rgb = clamp(water.shallow_tint_and_f0.xyz, vec3<f32>(0.0), vec3<f32>(MAX_TINT_CHANNEL));
    let deep_rgb = clamp(water.deep_tint_and_caustics.xyz, vec3<f32>(0.0), vec3<f32>(MAX_TINT_CHANNEL));
    var floor_gain = vec3<f32>(1.0);
    @if(VERTEX_UVS_A) {
        let floor_uv = (in.uv + floor_shift_m(ripple_n, view_dir, depth_m)) / SLATE_TILE_M;
        let texel = textureSampleBias(floor_albedo, floor_sampler, floor_uv, view.mip_bias).rgb;
        // Only the transmitted light carries slate detail. Fade it out under
        // shore foam, leaving the brass and the fixed shoreline undistorted.
        let reveal = smoothstep(0.08, 0.16, depth_m);
        floor_gain = mix(floor_gain, clamp(texel / SLATE_MEAN, vec3<f32>(0.25), vec3<f32>(2.0)), 0.55 * reveal);
    }
    let body = mix(deep_rgb, shallow_rgb * floor_gain, transmittance);
    let lit_body = body + shallow_rgb * caustic;
    let refl_dir = reflect(-view_dir, ripple_n);
    let sky_t = clamp(refl_dir.y, 0.0, 1.0);
    // The fog colour carries hour and weather. Reflected sky takes all of it.
    let sky_light = hour();
    let day = mix(vec3<f32>(1.0), sky_light, HOUR_SHARE);
    let sky_refl = mix(SKY_HORIZON_COLOR, SKY_ZENITH_COLOR, sky_t) * sky_light;
    var color = mix(lit_body * day, sky_refl, fresnel);
    color = mix(color, FOAM_COLOR * day, foam * 0.75);

    let snow_sss = snow_sss_tint(
        ripple_n,
        sun_dir,
        view_dir,
        water.climate_and_snow.z,
        water.snow_sss_and_alpha.xyz,
        water.climate_and_snow.w,
    );
    color = color + snow_sss * day;

    var shadow = 1.0;
    if (lights.directional_lights[0].flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        let view_z = (view.view_from_world * in.world_position).z;
        shadow = fetch_directional_shadow(0u, in.world_position, vec3<f32>(0.0, 1.0, 0.0), view_z, in.position.xy);
    }
    let slope = ripple_n.xz / max(ripple_n.y, 0.05);
    let slope_dx = dpdx(slope);
    let slope_dy = dpdy(slope);
    let footprint = dot(slope_dx, slope_dx) + dot(slope_dy, slope_dy);
    let glint = glitter_light(lights.directional_lights[0].color.rgb, rain, shadow)
        * sun_glitter(ripple_n, view_dir, sun_dir, water.shallow_tint_and_f0.w, footprint)
        * (1.0 - foam);
    color = color + glint;
    let distance_m = distance(view.world_position, world_pos);
    color = mix(color, slate(fog.base_color.rgb) * HAZE_LEVEL, mist(distance_m));

    let avg_transmittance = (transmittance.x + transmittance.y + transmittance.z) * (1.0 / 3.0);
    let optical_alpha = clamp(1.0 - avg_transmittance + fresnel * 0.65 + foam * 0.75, 0.0, 1.0);
    let min_alpha = clamp(water.snow_sss_and_alpha.w, 0.0, 1.0);
    // A reflection is not thinned by clear water.
    let glint_alpha = max(max(glint.x, glint.y), glint.z);
    let alpha = clamp(max(max(optical_alpha, min_alpha), glint_alpha), 0.0, 1.0);
    return vec4<f32>(max(color, vec3<f32>(0.0)), alpha);
}
