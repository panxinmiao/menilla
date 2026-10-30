// Gamma-byte arithmetic used by the WoW 1.12 UI and effect pipelines.
// SPDX-License-Identifier: MIT OR Apache-2.0.
struct FullscreenOut {
    @builtin(position) position: vec4<f32>,
};
@vertex fn vs_fullscreen(@builtin(vertex_index) index: u32) -> FullscreenOut {
    let p = array<vec2<f32>, 3>(vec2<f32>(-1.0,-1.0), vec2<f32>(3.0,-1.0), vec2<f32>(-1.0,3.0));
    var out: FullscreenOut;
    out.position = vec4<f32>(p[index], 0.0, 1.0);
    return out;
}
fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let v = max(c, vec3<f32>(0.0));
    return select(1.055 * pow(v, vec3<f32>(1.0/2.4)) - 0.055, v * 12.92, v <= vec3<f32>(0.0031308));
}
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let v = max(c, vec3<f32>(0.0));
    return select(pow((v + 0.055) / 1.055, vec3<f32>(2.4)), v / 12.92, v <= vec3<f32>(0.04045));
}
