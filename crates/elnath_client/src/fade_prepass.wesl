// The prepass of every material built on `StandardMaterial`. It must drop the
// same pixels as the color pass, or the depth test leaves holes in a crossfade.
// Otherwise it writes what Bevy's pbr_prepass.wesl does for these materials,
// which are never bindless.
import bevy_pbr::{
    prepass::io::VertexOutput,
    render::{
        mesh_bindings::mesh,
        mesh_view_bindings::view,
        pbr_bindings,
        pbr_functions,
        pbr_prepass_functions,
        pbr_types,
    },
};
@if(PREPASS_FRAGMENT)
import bevy_pbr::prepass::io::FragmentOutput;

fn drop_faded(in: VertexOutput) {
    @if(VISIBILITY_RANGE_DITHER) {
        if faded(in.position.xy, in.visibility_range_dither) {
            discard;
        }
    }
}

@if(!PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput) {
    pbr_prepass_functions::prepass_sample_color_and_alpha_discard(in);
    drop_faded(in);
}

@if(PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var out: FragmentOutput;
    @if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
    @if(NORMAL_PREPASS) {
        let flags = pbr_bindings::material.flags;
        let double_sided = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u;
        let front = pbr_functions::winding_corrected_front_facing(mesh[in.instance_index].flags, is_front);
        var normal = pbr_functions::prepare_world_normal(in.world_normal, double_sided, front);
        @if(VERTEX_UVS && VERTEX_TANGENTS && STANDARD_MATERIAL_NORMAL_MAP) {
            let uv = (pbr_bindings::material.uv_transform * vec3<f32>(in.uv, 1.0)).xy;
            let texel = textureSampleBias(
                pbr_bindings::normal_map_texture,
                pbr_bindings::normal_map_sampler,
                uv,
                view.mip_bias,
            ).rgb;
            let tbn = pbr_functions::calculate_tbn_mikktspace(normal, in.world_tangent);
            normal = pbr_functions::apply_normal_mapping(flags, tbn, double_sided, front, texel);
        }
        out.normal = vec4<f32>(normal * 0.5 + 0.5, 1.0);
    }
    @if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    pbr_prepass_functions::prepass_sample_color_and_alpha_discard(in);
    drop_faded(in);
    return out;
}
