struct Glyph {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
};

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@vertex
fn vertex(@location(0) clip: vec4f, @location(1) uv: vec2f, @location(2) color: vec4f) -> Glyph {
    return Glyph(clip, uv, color);
}

@fragment
fn fragment(glyph: Glyph) -> @location(0) vec4f {
    return textureSample(atlas, atlas_sampler, glyph.uv) * glyph.color;
}
