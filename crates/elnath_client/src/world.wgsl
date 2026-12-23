// Linear-light palette. Positions and signed shoreline depths are in metres.
const SKY = 1u;
const WATER = 2u;
const LEAVES = 3u;
const MEADOW = 4u;
const PAVERS = 5u;
const ROOF = 6u;

// Paving patterns: 0 is the painted sheet and 1 is staggered setts.
const RADIAL = 2u;
const COURSE_M = 0.2;
const STONE_M = 0.29;
const JOINT_M = 0.012;
const JOINT_FADE_M = vec2<f32>(12.0, 25.0);
// Average linear colour of stone.png.
const STONE_MEAN = vec3<f32>(0.619, 0.589, 0.583);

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

// Mist thickens over the active region, then eases to full strength across the
// distant terrain so each ring stays paler than the one in front of it.
const NEAR_HAZE_M = 68.0;
const FAR_HAZE_M = 260.0;
const FULL_HAZE = 0.94;
// Where far surfaces have fully taken on the hour, weather and render style.
const GRADED_M = 128.0;

// Matches Air in atmosphere.rs.
struct Air {
    // Sunlight left on far surfaces in rgb, colour saturation in alpha.
    light: vec4<f32>,
    // Distance of full haze in metres, its strength, and how much wider the
    // steps between painted tones get. The last lane is unused.
    veil: vec4<f32>,
}

// Zero up to the end of the characters' own fog, so nothing near them changes.
fn remote(distance_m: f32) -> f32 {
    return smoothstep(NEAR_HAZE_M, GRADED_M, distance_m);
}

fn graded(color: vec3<f32>, distance_m: f32, air: Air) -> vec3<f32> {
    let grey = dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
    let hue = max(mix(vec3<f32>(grey), color, air.light.a), vec3<f32>(0.0));
    return mix(color, hue * air.light.rgb, remote(distance_m));
}

fn haze(color: vec3<f32>, distance_m: f32, air: Air) -> vec3<f32> {
    let near = min(distance_m, NEAR_HAZE_M);
    let mist = 1.0 - exp(-0.00044 * pow(max(near - 6.0, 0.0), 2.0));
    let veil = mix(mist * FULL_HAZE, air.veil.y, smoothstep(NEAR_HAZE_M, air.veil.x, distance_m));
    return mix(color, fog.base_color.rgb, veil);
}

fn sky(ray: vec3<f32>) -> vec3<f32> {
    let y = ray.y;
    let horizon = vec3<f32>(1.0, 0.85, 0.75);
    let blue = mix(vec3<f32>(0.12,0.66,1.0), vec3<f32>(0.012,0.23,0.8),
                   smoothstep(0.09,0.55,y));
    var color = mix(horizon, blue, smoothstep(0.0,0.24,y));
    // Stacked banks of sunlit cumulus with a cool, flat base.
    let cloud = ray.xz * 2.25 / max(0.22,y + 0.18);
    let mass = wash(cloud) + 0.36 * wash(cloud * 3.2) + 0.11 * wash(cloud * 10.0);
    let light = mix(vec3<f32>(0.66,0.83,1.0), vec3<f32>(1.15,1.1,1.0),
                    smoothstep(0.76,0.94,mass));
    color = mix(color, light, smoothstep(0.74,0.80,mass) * smoothstep(0.04,0.19,y));

    // Overlapping ridgelines beyond the playable tile. Direction space keeps
    // the skyline continuous across the dome seam and during camera orbit.
    let d = normalize(ray.xz + vec2<f32>(0.00001));
    for (var i = 0; i < 3; i++) {
        let layer = f32(i);
        let q = d * (5.0 + 3.0 * layer) + 17.0 * layer;
        let ridge = 0.124 + 0.21 * wash(q) + 0.05 * wash(q * 4.0)
                    + 0.016 * wash(q * 14.0) - 0.082 * layer;
        let slope = wash(q + vec2<f32>(0.14,0.0)) - wash(q);
        var rock = mix(vec3<f32>(0.34,0.57,0.90),vec3<f32>(0.11,0.48,0.58), layer * 0.45);
        rock += 0.092 * smoothstep(0.0,0.04,slope);
        rock = mix(rock, vec3<f32>(0.91,0.97,1.0), smoothstep(0.28,0.289,y + slope * 0.24 + wash(q * 9.0) * 0.033));
        color = mix(color, mix(vec3<f32>(0.65,0.83,1.0),rock,smoothstep(-0.07,0.21,y)), 1.0 - smoothstep(ridge, ridge + 0.002, y));
    }
    return color;
}

fn water(p: vec2<f32>, depth: f32, time: f32, shadow: f32) -> vec3<f32> {
    let tide = textureSample(sheet, brush, p * 0.37 + vec2<f32>(time * 0.045,-time * 0.065)).rgb;
    let tilt = tide.rg * 2.0 - 1.0;
    let wave = wash(p * vec2<f32>(2.8,10.0) + tilt + vec2<f32>(time * 0.4,time * 0.8));
    let swell = sin(p.x * 4.2 + p.y * 11.0 - time * 1.7 + 4.0 * wave);
    let shoal = depth + 0.036 * swell + tilt.y * 0.053;
    var color = mix(vec3<f32>(0.09,0.88,0.77), vec3<f32>(0.006,0.31,0.66),
                    smoothstep(0.04,0.83,shoal));
    color *= mix(vec3<f32>(0.48,0.69,0.94), vec3<f32>(1.0),shadow);
    color += vec3<f32>(0.08,0.17,0.17) * step(0.63, wave);
    let foam = max(1.0 - smoothstep(0.038,0.05,shoal),
                   (1.0 - smoothstep(0.009,0.017,abs(shoal - 0.117))) * step(0.35,wave));
    let glint = smoothstep(0.84,0.90,wave + 0.13 * swell);
    return mix(color,vec3<f32>(0.87,1.05,1.1),max(foam,max(glint * 0.57,tide.b * 0.78)));
}

// A thin water film on level stone darkens it, mirrors the sky at grazing
// angles and catches a narrow sun streak. No scene reflections.
fn wet_stone(color: vec3<f32>, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
             sun: vec3<f32>, sunlight: vec3<f32>, wet: f32) -> vec3<f32> {
    let film = wet * smoothstep(0.7, 0.95, n.y) * (0.6 + 0.4 * wash(p.xz * 0.9));
    let fresnel = 0.02 + 0.98 * pow(1.0 - saturate(dot(n, v)), 5.0);
    let glint = pow(saturate(dot(n, normalize(sun + v))), 90.0);
    let damp = color * (1.0 - 0.2 * film);
    return mix(damp, fog.base_color.rgb, film * min(fresnel * 2.0, 0.6))
        + sunlight * (0.45 * glint * film);
}

// Stone tint in rgb and how far it replaces the painted sheet in alpha.
// `q` is metres from the slab centre, with y along the street. The pixel
// footprint comes from `q` because the angle and stone index jump at seams.
fn joints(q: vec2<f32>, pattern: u32, distance_m: f32) -> vec4<f32> {
    var across = q.y;
    if pattern == RADIAL {
        across = length(q);
    }
    let row = floor(across / COURSE_M);
    let bond = 0.5 * abs(row % 2.0);
    var along = q.x / STONE_M + bond;
    var stone_m = STONE_M;
    var stone = floor(along);
    if pattern == RADIAL {
        // A whole number of stones closes every ring.
        let turn = 6.2831853;
        let count = max(6.0, round(turn * (row + 0.5) * COURSE_M / STONE_M));
        along = (atan2(q.y, q.x) / turn + 0.5) * count + bond;
        stone_m = turn * across / count;
        stone = floor(along) % count;
    }
    let u = fract(along);
    let v = fract(across / COURSE_M);
    let gap = min(min(u, 1.0 - u) * stone_m, min(v, 1.0 - v) * COURSE_M);
    let footprint = fwidth(q);
    let pixel = max(max(footprint.x, footprint.y), 0.0005);
    // Joints blend into the average tone as they shrink below a pixel, and
    // always by 25 m.
    let near = (1.0 - smoothstep(JOINT_M, 4.0 * JOINT_M, pixel))
             * (1.0 - smoothstep(JOINT_FADE_M.x, JOINT_FADE_M.y, distance_m));
    let mortar = 1.0 - smoothstep(JOINT_M - 0.5 * pixel, JOINT_M + 0.5 * pixel + 0.004, gap);
    let tone = 0.86 + 0.24 * hash(vec2<f32>(stone, row) + 0.5);
    let warm = mix(vec3<f32>(0.97, 0.98, 1.04), vec3<f32>(1.04, 1.0, 0.94),
                   hash(vec2<f32>(row, stone) + 7.5));
    let slab = mix(tone * warm, vec3<f32>(0.5, 0.44, 0.52), mortar);
    return vec4<f32>(mix(vec3<f32>(0.93), slab, near), 1.0);
}

const PIGMENT_GAIN = 1.39;
const LEAF_CUT = 0.42;

// How far a leaf's painted value shifts its diffuse light.
fn leaf_light(value: f32) -> f32 {
    return (value - 0.46) * 0.56;
}

fn cel(base: vec3<f32>, surface: u32, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
       sun: vec3<f32>, shadow: f32, card: vec2<f32>,
       laid: vec4<f32>, soft: f32) -> vec3<f32> {
    // Project vertical faces along their dominant axis, keeping a common
    // scale across adjacent pieces. Roof rows follow the sloping eaves.
    let wall = vec2<f32>(select(p.x,p.z,abs(n.x)>abs(n.z)), -p.y);
    var uv = select(wall,p.xz,abs(n.y)>0.68) * 0.41;
    if surface == LEAVES {
        uv = card;
    } else if surface == PAVERS {
        uv *= 0.78;
    } else if surface == ROOF && abs(n.y)>0.15 && abs(n.x)>0.1 {
        uv = vec2<f32>(p.z * 0.35, -p.y * 0.59);
    }
    let stroke = textureSample(sheet,brush,uv);
    if surface == LEAVES && stroke.a < LEAF_CUT {
        discard;
    }
    // Patterned paving replaces the sheet, whose own joints would show through.
    let texel = mix(stroke.rgb, STONE_MEAN * laid.rgb, laid.a);
    var pigment = base * texel * PIGMENT_GAIN;
    var diffuse = dot(n,sun);
    if surface == LEAVES {
        diffuse += leaf_light(stroke.g);
    } else if surface == MEADOW {
        let meadow = wash(p.xz * 0.32) + 0.26 * wash(p.xz * 5.0);
        pigment *= 0.83 + 0.24 * smoothstep(0.42,0.64,meadow);
        pigment += vec3<f32>(0.1,0.078,0.0) * step(0.83,meadow);
    }
    return tone(pigment, diffuse, n, v, shadow, soft);
}

// Three painted tones, then a warm rim and a plum outline. Tree impostors bake
// their pigment and light it here as well. `soft` widens both steps.
fn tone(pigment: vec3<f32>, diffuse: f32, n: vec3<f32>, v: vec3<f32>, shadow: f32,
        soft: f32) -> vec3<f32> {
    let shade = pigment * vec3<f32>(0.44,0.49,0.78) + vec3<f32>(0.027,0.032,0.093);
    let mid = pigment * vec3<f32>(0.84,0.82,0.95) + vec3<f32>(0.018,0.02,0.052);
    let lit = pigment * vec3<f32>(1.22,1.09,0.89);
    let key = diffuse * shadow;
    var color = mix(shade,mid,smoothstep(0.08 - soft,0.115 + soft,key));
    color = mix(color,lit,smoothstep(0.40 - soft,0.44 + soft,key));
    // A thin plum edge and an adjacent golden rim on curved silhouettes.
    let facing = abs(dot(n,v));
    let rim = pow(1.0 - min(facing,1.0),3.0);
    color += vec3<f32>(0.21,0.17,0.1) * rim * max(0.0,diffuse) * shadow;
    let edge = (1.0 - smoothstep(0.045,0.115,facing)) * (1.0 - abs(n.y));
    return mix(color,vec3<f32>(0.046,0.035,0.11),edge * 0.58);
}
