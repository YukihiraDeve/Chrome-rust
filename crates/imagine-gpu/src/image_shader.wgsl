@group(0) @binding(0) var image_texture: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
};

@vertex
fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) rect: vec4<f32>,
    @location(1) opacity: f32,
) -> Vertex {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let uv = corners[index];
    return Vertex(vec4<f32>(rect.xy + uv * rect.zw, 0.0, 1.0), uv, opacity);
}

@fragment
fn fs_main(in: Vertex) -> @location(0) vec4<f32> {
    // L'opacité module les quatre canaux de la texture déjà prémultipliée.
    return textureSample(image_texture, image_sampler, in.uv) * in.opacity;
}
