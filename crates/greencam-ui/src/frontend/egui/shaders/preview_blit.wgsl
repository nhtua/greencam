// Direct, gamma-space presentation of one compositor preview slot.
// The popup surface is non-sRGB, so sampled bytes are passed through without
// the sRGB conversion used by the compositor's aspect-blit shader.

struct AspectUniforms {
    scale: vec2<f32>,
    offset: vec2<f32>,
}

@group(0) @binding(0) var<uniform> aspect: AspectUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let xy = TRIANGLE_XY[index];
    var out: VertexOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Destination UV y=1 is the top; source texture row zero is also the top.
    let src_uv = vec2<f32>(
        in.uv.x * aspect.scale.x + aspect.offset.x,
        (1.0 - in.uv.y) * aspect.scale.y + aspect.offset.y,
    );
    if (src_uv.x < 0.0 || src_uv.x > 1.0 || src_uv.y < 0.0 || src_uv.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    return textureSample(src_tex, src_sampler, src_uv);
}
