// Linear-light palette. Positions and signed shoreline depths are in metres.
const SKY = 1u;
const WATER = 2u;
const LEAVES = 3u;
const MEADOW = 4u;
const PAVERS = 5u;
const ROOF = 6u;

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

fn haze(color: vec3<f32>, distance_m: f32) -> vec3<f32> {
    let mist = 1.0 - exp(-0.00044 * pow(max(distance_m - 6.0, 0.0), 2.0));
    return mix(color, fog.base_color.rgb, mist * 0.94);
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

fn cel(base: vec3<f32>, surface: u32, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
       sun: vec3<f32>, shadow: f32, card: vec2<f32>) -> vec3<f32> {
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
    if surface == LEAVES && stroke.a < 0.42 {
        discard;
    }
    var pigment = base * stroke.rgb * 1.39;
    var diffuse = dot(n,sun);
    if surface == LEAVES {
        diffuse += (stroke.g - 0.46) * 0.56;
    } else if surface == MEADOW {
        let meadow = wash(p.xz * 0.32) + 0.26 * wash(p.xz * 5.0);
        pigment *= 0.83 + 0.24 * smoothstep(0.42,0.64,meadow);
        pigment += vec3<f32>(0.1,0.078,0.0) * step(0.83,meadow);
    }
    let shade = pigment * vec3<f32>(0.44,0.49,0.78) + vec3<f32>(0.027,0.032,0.093);
    let mid = pigment * vec3<f32>(0.84,0.82,0.95) + vec3<f32>(0.018,0.02,0.052);
    let lit = pigment * vec3<f32>(1.22,1.09,0.89);
    let key = diffuse * shadow;
    var color = mix(shade,mid,smoothstep(0.08,0.115,key));
    color = mix(color,lit,smoothstep(0.40,0.44,key));
    // A thin plum edge and an adjacent golden rim on curved silhouettes.
    let facing = abs(dot(n,v));
    let rim = pow(1.0 - min(facing,1.0),3.0);
    color += vec3<f32>(0.21,0.17,0.1) * rim * max(0.0,diffuse) * shadow;
    let edge = (1.0 - smoothstep(0.045,0.115,facing)) * (1.0 - abs(n.y));
    return mix(color,vec3<f32>(0.046,0.035,0.11),edge * 0.58);
}
