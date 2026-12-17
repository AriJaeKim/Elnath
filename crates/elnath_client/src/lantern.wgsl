// Wrap the diffuse response around silhouettes and soften the core of the pool.
// The camera is perspective. Bevy supplies linear candela and inverse range squared.
fn lantern(pixel: vec2<f32>, point: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let z = (view.view_from_world * vec4<f32>(point, 1.0)).z;
    let index = clusters::view_fragment_cluster_index(pixel, z, false);
    let span = clusters::unpack_clusterable_object_index_ranges(index);
    var glow = vec3<f32>(0.0);
    for (var i = span.first_point_light_index_offset; i < span.first_spot_light_index_offset; i++) {
        let lamp = clustered_lights.data[clusters::get_clusterable_object_id(i)];
        let delta = lamp.position_radius.xyz - point;
        let d2 = dot(delta, delta);
        let falloff = max(0.0, 1.0 - d2 * lamp.color_inverse_square_range.w);
        let wrap = max(0.0, 0.38 + 0.62 * dot(normal, delta * inverseSqrt(max(0.001, d2))));
        glow += lamp.color_inverse_square_range.rgb * (0.008 * wrap * falloff * falloff / (1.6 + d2));
    }
    return glow;
}
