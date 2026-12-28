// The shadow and depth passes must see the same holes as the color pass.
import bevy_pbr::prepass::io::VertexOutput;
@if(PREPASS_FRAGMENT)
import bevy_pbr::prepass::io::FragmentOutput;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var sheet: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;

fn cut(in: VertexOutput) {
    @if(VERTEX_UVS_A && MAY_DISCARD) {
        if textureSample(sheet, brush, in.uv).a < 0.42 {
            discard;
        }
    }
    @if(VISIBILITY_RANGE_DITHER) {
        if faded(in.position.xy, in.visibility_range_dither) {
            discard;
        }
    }
}

// Depth and shadow maps have no color target.
@if(!PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput) {
    cut(in);
}

@if(PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    var out: FragmentOutput;
    @if(NORMAL_PREPASS) {
        // World surfaces draw both sides. Screen y points down, so this order
        // always gives the side facing the camera.
        let facing = cross(dpdy(in.world_position.xyz), dpdx(in.world_position.xyz));
        let normal = normalize(in.world_normal);
        out.normal = vec4<f32>(select(normal, -normal, dot(normal, facing) < 0.0) * 0.5 + 0.5, 1.0);
    }
    @if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
    cut(in);
    return out;
}
