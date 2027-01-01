// Cosine between the normal and a lamp where light returning through skin peaks,
// and how far either side it fades to zero. The band ends inside the wrapped
// diffuse, so it never lights a point that the lamp itself leaves dark.
const LAMP_SCATTER_CENTER_COS: f32 = -0.05;
const LAMP_SCATTER_REACH_COS: f32 = 0.55;

// Share of a lamp's light that leaves again near its terminator, in [0, 1].
fn lamp_scatter_band(facing: f32) -> f32 {
    let d = saturate(abs(facing - LAMP_SCATTER_CENTER_COS) / LAMP_SCATTER_REACH_COS);
    return (1.0 - d * d) * (1.0 - d * d);
}

// Wrap the diffuse response around silhouettes and soften the core of the pool.
// The camera is perspective. Bevy supplies linear candela and inverse range squared.
// `scatter` is the linear RGB gain of light that comes back out at the terminator.
// Silk's depth prepass imports no view or clusters, hence the guards.
@if(!PREPASS_PIPELINE)
fn lantern_scattered(pixel: vec2<f32>, point: vec3<f32>, normal: vec3<f32>, scatter: vec3<f32>) -> vec3<f32> {
    let z = (view.view_from_world * vec4<f32>(point, 1.0)).z;
    let index = clusters::view_fragment_cluster_index(pixel, z, false);
    let span = clusters::unpack_clusterable_object_index_ranges(index);
    var glow = vec3<f32>(0.0);
    for (var i = span.first_point_light_index_offset; i < span.first_spot_light_index_offset; i++) {
        let lamp = clustered_lights.data[clusters::get_clusterable_object_id(i)];
        let delta = lamp.position_radius.xyz - point;
        let d2 = dot(delta, delta);
        if !lamp_in_range(d2, lamp.color_inverse_square_range) {
            continue;
        }
        let falloff = 1.0 - d2 * lamp.color_inverse_square_range.w;
        let facing = dot(normal, delta * inverseSqrt(max(0.001, d2)));
        let wrap = max(0.0, 0.38 + 0.62 * facing);
        glow += lamp.color_inverse_square_range.rgb * (0.008 * falloff * falloff / (1.6 + d2))
            * (wrap + scatter * lamp_scatter_band(facing));
    }
    return glow;
}

// Lamp light on anything that does not scatter it.
@if(!PREPASS_PIPELINE)
fn lantern(pixel: vec2<f32>, point: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    return lantern_scattered(pixel, point, normal, vec3<f32>(0.0));
}
