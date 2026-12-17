// The shadow pass must see the same holes as the color pass.
import bevy_pbr::prepass::io::VertexOutput;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var sheet: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var brush: sampler;

@fragment
fn fragment(in: VertexOutput) {
    @if(VERTEX_UVS_A && MAY_DISCARD) {
        if textureSample(sheet, brush, in.uv).a < 0.42 {
            discard;
        }
    }
}
