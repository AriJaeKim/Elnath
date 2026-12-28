// Linear-light palette. Positions and signed shoreline depths are in metres.
const SKY = 1u;
const WATER = 2u;
const LEAVES = 3u;
const MEADOW = 4u;

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(v, v);
    return select(fallback, v * inverseSqrt(max(len_sq, 1e-10)), len_sq > 1e-10);
}

fn safe_normalize2(v: vec2<f32>, fallback: vec2<f32>) -> vec2<f32> {
    let len_sq = dot(v, v);
    return select(fallback, v * inverseSqrt(max(len_sq, 1e-10)), len_sq > 1e-10);
}

fn hash(p: vec2<f32>) -> f32 {
    var q = fract(p.xyx * vec3<f32>(0.1031, 0.1030, 0.0973));
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn wash(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let t = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2<f32>(1,0)), t.x),
               mix(hash(i + vec2<f32>(0,1)), hash(i + 1.0), t.x), t.y);
}

// Mist (mist.wgsl) thickens to full strength across the distant terrain so each
// ring stays paler than the one in front of it.
const FAR_HAZE_M = 260.0;
// Where far surfaces have fully taken on the hour, weather and render style.
const GRADED_M = 128.0;

// Matches Air in atmosphere.rs.
struct Air {
    // Sunlight left on far surfaces in rgb, colour saturation in alpha.
    light: vec4<f32>,
    // Distance of full haze in metres, its strength, and how much wider the
    // steps between painted tones get. The last lane is how far dark surfaces
    // lean to blue slate, 0 by day and outside the Hybrid style.
    veil: vec4<f32>,
}

// Shade turns blue slate at dusk and at night. The tint keeps the luminance of
// a neutral surface. Luminance is measured against the light of the hour: full
// tint up to the first bound, none from the second, where sunlit paint lies.
// Matches the constants in atmosphere.rs.
const SLATE_SHADE = vec3<f32>(0.8, 1.0, 1.589);
const SLATE_FULL_Y = 0.16;
const SLATE_NONE_Y = 0.4;

fn slate_shadow(color: vec3<f32>, strength: f32) -> vec3<f32> {
    if strength <= 0.0 {
        return color;
    }
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    let day_y = dot(mix(vec3<f32>(1.0), hour(), 0.85), luma);
    let y = dot(color, luma) / max(day_y, 1e-4);
    let shade = 1.0 - smoothstep(SLATE_FULL_Y, SLATE_NONE_Y, y);
    return color * mix(vec3<f32>(1.0), SLATE_SHADE, strength * shade);
}

// Zero up to the end of the characters' own fog, so nothing near them changes.
fn remote(distance_m: f32) -> f32 {
    return smoothstep(NEAR_HAZE_M, GRADED_M, distance_m);
}

// Least luminance the far grade leaves a surface of luminance `y` in haze of
// luminance `haze_y`. Bright surfaces stop at the haze. Dark ones may move away
// from it by FAR_DIP of their gap, which the thicker haze closes again.
// Matches the constant in atmosphere.rs.
const FAR_DIP = 0.4;

fn far_floor(y: f32, haze_y: f32) -> f32 {
    return min(y, haze_y) - FAR_DIP * max(haze_y - y, 0.0);
}

// Callers that add lantern light do so afterwards, so warm pools skip both steps.
fn graded(lit: vec3<f32>, distance_m: f32, air: Air) -> vec3<f32> {
    let color = slate_shadow(lit, air.veil.w);
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    let grey = dot(color, luma);
    let hue = max(mix(vec3<f32>(grey), color, air.light.a), vec3<f32>(0.0));
    let dim = hue * air.light.rgb;
    let haze_y = dot(slate(fog.base_color.rgb), luma) * HAZE_LEVEL;
    let lift = max(far_floor(grey, haze_y) / max(dot(dim, luma), 1e-4), 1.0);
    return mix(color, dim * lift, remote(distance_m));
}

// Fog colour at a clear midday. The characters' shader uses the same reference.
const NOON_FOG = vec3<f32>(0.54, 0.79, 1.0);
// Colour the world keeps from the fog, and how bright its haze is beside it.
// Matches the constants in atmosphere.rs.
const HAZE_CHROMA = 0.5;
const HAZE_LEVEL = 0.8;

fn slate(color: vec3<f32>) -> vec3<f32> {
    let grey = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    return mix(vec3<f32>(grey), color, HAZE_CHROMA);
}

// Light of the hour and weather, neutral at a clear midday.
fn hour() -> vec3<f32> {
    return slate(fog.base_color.rgb) / slate(NOON_FOG);
}

fn haze(color: vec3<f32>, distance_m: f32, air: Air) -> vec3<f32> {
    let veil = layered_mist(distance_m, air.veil.x, air.veil.y);
    return mix(color, slate(fog.base_color.rgb) * HAZE_LEVEL, veil);
}

const HORIZON = vec3<f32>(0.50, 0.55, 0.60);

// The open sky without the skyline, for the dome and for reflections. `soft`
// blurs the cloud edges, from 0 (dome) to 1 (rough stone).
fn heavens(ray: vec3<f32>, soft: f32) -> vec3<f32> {
    let y = max(ray.y, 0.0);
    let slate_blue = mix(vec3<f32>(0.25, 0.34, 0.44), vec3<f32>(0.10, 0.155, 0.235),
                         smoothstep(0.09, 0.6, y));
    var color = mix(HORIZON, slate_blue, smoothstep(0.0, 0.3, y));
    // Stacked banks of cloud, pewter below and pale where the sun reaches.
    let cloud = ray.xz * 2.25 / max(0.22, y + 0.18);
    let mass = wash(cloud) + 0.36 * wash(cloud * 3.2) + 0.11 * wash(cloud * 10.0);
    let light = mix(vec3<f32>(0.27, 0.32, 0.38), vec3<f32>(0.74, 0.72, 0.68),
                    smoothstep(0.72, 1.02, mass));
    let bank = smoothstep(0.62 - 0.3 * soft, 0.86 + 0.3 * soft, mass);
    return mix(color, light, 0.85 * bank * smoothstep(0.02, 0.19, y));
}

fn sky(ray: vec3<f32>) -> vec3<f32> {
    let y = ray.y;
    var color = heavens(ray, 0.0);
    // The feet of the ridges fade into the haze that ends the terrain. The
    // caller multiplies by `hour`, which turns this into the colour in `haze`.
    let foot = slate(NOON_FOG) * HAZE_LEVEL;
    // Overlapping ridgelines beyond the playable tile. Direction space keeps
    // the skyline continuous across the dome seam and during camera orbit.
    // Even with all washes at 1, the fade ends at 0.402 - 0.082 * layer.
    // Leave 0.001 headroom for rounding. Each later ridge is lower.
    let ridge_ceiling = vec3<f32>(0.403, 0.321, 0.239);
    let d = safe_normalize2(ray.xz, vec2<f32>(1.0, 0.0));
    for (var i = 0; i < 3; i++) {
        if y >= ridge_ceiling[i] {
            break;
        }
        let layer = f32(i);
        let q = d * (5.0 + 3.0 * layer) + 17.0 * layer;
        let base = wash(q);
        let ridge = 0.124 + 0.21 * base + 0.05 * wash(q * 4.0)
                    + 0.016 * wash(q * 14.0) - 0.082 * layer;
        let slope = wash(q + vec2<f32>(0.14,0.0)) - base;
        var rock = mix(vec3<f32>(0.27,0.33,0.40),vec3<f32>(0.13,0.19,0.22), layer * 0.45);
        rock += 0.05 * smoothstep(0.0,0.04,slope);
        rock = mix(rock, vec3<f32>(0.58,0.62,0.66), smoothstep(0.28,0.289,y + slope * 0.24 + wash(q * 9.0) * 0.033));
        color = mix(color, mix(foot,rock,smoothstep(-0.07,0.21,y)), 1.0 - smoothstep(ridge, ridge + 0.002, y));
    }
    return color;
}

const PIGMENT_GAIN = 1.39;
const PIGMENT_CHROMA = 0.62;
const PIGMENT_LEVEL = 0.62;
const LEAF_CUT = 0.42;

// How far a leaf's painted value shifts its diffuse light.
fn leaf_light(value: f32) -> f32 {
    return (value - 0.46) * 0.56;
}

// Three painted tones, then a warm rim and a dark outline. Tree impostors bake
// their pigment and light it here as well. `soft` widens both steps.
fn tone(paint: vec3<f32>, diffuse: f32, n: vec3<f32>, v: vec3<f32>, shadow: f32,
        soft: f32) -> vec3<f32> {
    // Weathered pigment: the source palettes are far brighter than the stone.
    let grey = dot(paint, vec3<f32>(0.2126, 0.7152, 0.0722));
    let pigment = mix(vec3<f32>(grey), paint, PIGMENT_CHROMA) * PIGMENT_LEVEL;
    let shade = pigment * vec3<f32>(0.40,0.47,0.60) + vec3<f32>(0.012,0.016,0.026);
    let mid = pigment * vec3<f32>(0.78,0.79,0.86) + vec3<f32>(0.008,0.01,0.018);
    let lit = pigment * vec3<f32>(1.24,1.11,0.92);
    let key = diffuse * shadow;
    var color = mix(shade,mid,smoothstep(0.08 - soft,0.115 + soft,key));
    color = mix(color,lit,smoothstep(0.40 - soft,0.44 + soft,key));
    // A thin dark edge and an adjacent amber rim on curved silhouettes.
    let facing = abs(dot(n,v));
    let rim = pow(max(1.0 - min(facing, 1.0), 0.0), 3.0);
    color += vec3<f32>(0.14,0.11,0.07) * rim * max(0.0,diffuse) * shadow;
    let edge = (1.0 - smoothstep(0.045,0.115,facing)) * (1.0 - abs(n.y));
    return mix(color,vec3<f32>(0.026,0.026,0.045),edge * 0.58);
}
