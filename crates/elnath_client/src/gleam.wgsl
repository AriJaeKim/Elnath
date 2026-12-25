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
        let falloff = max(0.0, 1.0 - d2 * lamp.color_inverse_square_range.w);
        let l = delta * inverseSqrt(d2);
        let slope = dot(n, l);
        let warmth = mix(LAMP_RIM_TINT, LAMP_CORE_TINT, smoothstep(0.0, 0.65, falloff));
        let glow = lamp.color_inverse_square_range.rgb * warmth
                 * (LAMP_POOL_GAIN * falloff * falloff / (LAMP_CORE_D2_M2 + d2));
        light.pool += glow * max(0.0, 0.22 + 0.78 * slope);
        if slope > 0.0 {
            let h = normalize(l + v);
            let alpha = min(roughness + 0.45 * LAMP_GLASS_M * inverseSqrt(d2), 1.0);
            let lobe = D_GGX(alpha, saturate(dot(n, h))) * V_SmithGGXCorrelated(alpha, facing, slope);
            light.gleam += glow * 3.1415927 * slope * lobe * F_Schlick_vec(f0, 1.0, saturate(dot(v, h)));
        }
    }
    light.gleam = min(light.gleam, vec3<f32>(GLEAM_LIMIT));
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

// Slope of rain rings on standing water, in metres of world XZ.
fn rings(p: vec2<f32>, time: f32) -> vec2<f32> {
    var slope = vec2<f32>(0.0);
    for (var i = 0; i < 2; i++) {
        let layer = f32(i);
        let q = p * (3.4 + 1.7 * layer) + 11.3 * layer;
        let cell = floor(q);
        let seed = hash(cell + 3.7 * layer);
        let beat = time * (0.9 + 0.5 * seed) + seed * 7.0;
        let turn = floor(beat);
        let age = beat - turn;
        let drop = 0.3 + 0.4 * vec2<f32>(hash(cell + turn), hash(cell.yx - turn));
        let out = q - cell - drop;
        let reach = length(out);
        let front = reach - 0.3 * age;
        let envelope = smoothstep(0.0, 0.08, age) * (1.0 - age) * (1.0 - age);
        let ring = sin(front * 60.0) * exp(-900.0 * front * front) * envelope;
        slope += out / max(reach, 0.01) * ring;
    }
    return slope;
}
