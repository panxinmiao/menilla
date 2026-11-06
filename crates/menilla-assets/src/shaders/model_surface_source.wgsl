// Direct source functions from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 wow_model.wgsl.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
fn wow_env_uv(p_view: vec3<f32>, n_view: vec3<f32>) -> vec2<f32> {
    let refl = normalize(p_view - 2.0 * dot(p_view, n_view) * n_view);
    return refl.xy * 0.5 + vec2<f32>(0.5, 0.5);
}

// benilla 63167449: each texture stage applies its own translation/rotation/scale.
fn wow_uv_affine(uv_t: vec2<f32>, affine: vec4<f32>) -> vec2<f32> {
    let d = (uv_t - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.0 + affine.z, 1.0 + affine.w);
    let c = 1.0 + affine.x;
    return vec2<f32>(0.5 + d.x * c - d.y * affine.y, 0.5 + d.x * affine.y + d.y * c);
}

// Stage 1's colour combine on `prev`, the stage-0 result, by gx preset as the default device,
// Direct3D, maps it (`0x80a25c` = 4, 4, 13, 7, 5, 12 as `D3DTOP`, args TEXTURE and CURRENT, which
// the device never changes): 0 and 1 modulate, 2 BLENDTEXTUREALPHA interpolates by the texel's
// alpha, 3 adds, 4 modulates ×2, 5 BLENDDIFFUSEALPHA interpolates by `diffuse_a`, the vertex
// colour's alpha. Each stage's result saturates.
fn stage1_rgb(preset: u32, prev: vec3<f32>, tex: vec4<f32>, diffuse_a: f32) -> vec3<f32> {
    var c = prev * tex.rgb;
    if (preset == 2u) {
        c = mix(prev, tex.rgb, tex.a);
    } else if (preset == 3u) {
        c = prev + tex.rgb;
    } else if (preset == 4u) {
        c = 2.0 * prev * tex.rgb;
    } else if (preset == 5u) {
        c = mix(prev, tex.rgb, diffuse_a);
    }
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

// A stage's alpha on `prev`, the previous stage's (the diffuse alpha, for stage 0), by gx preset
// (`0x80a274`, args TEXTURE and CURRENT): 1 modulates, 3 adds, 4 modulates ×2, the rest
// (SELECTARG2) pass the previous.
fn stage_alpha(preset: u32, prev: f32, tex: f32) -> f32 {
    var a = prev;
    if (preset == 1u) {
        a = prev * tex;
    } else if (preset == 3u) {
        a = prev + tex;
    } else if (preset == 4u) {
        a = 2.0 * prev * tex;
    }
    return clamp(a, 0.0, 1.0);
}

// Zero-safe normalize. M2s author `(0,0,0)` normals (`Creature\QuirajProphet`) and the reference
// lights them: `Model2.bls` normalizes with `RSQ`/`MUL`, where `0 × INF` is 0, leaving the SH DC
// term. `normalize(0)` is NaN, which clamps to 0 and blacks the batch. Wrapping `normalize`
// rather than `v · inverseSqrt(l2)` keeps every nonzero normal's bits.
fn wow_normalize(v: vec3<f32>) -> vec3<f32> {
    let l2 = dot(v, v);
    return select(vec3<f32>(0.0), normalize(v), l2 > 1e-12);
}

// The production fullbright lane delegates to the same source surface program.
// Its existing world-light binding is intentionally absent until the complete
// scene gamma/lighting route is migrated; this adapter adds no invented light.
fn wow_fullbright_surface(tex0: vec4<f32>, tex1: vec4<f32>, vertex_color: vec4<f32>,
    anim_tint: vec3<f32>, instance: vec4<f32>, highlight: vec3<f32>, modes: vec4<f32>, alpha_ref: f32) -> vec4<f32> {
    var i: WowLightingInput;
    i.header[2] = vec4<f32>(0.0, 0.0, 1.0, 0.0);
    i.model_flags = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    i.clutter_fade = vec4<f32>(0.0, 0.0, modes.x, 0.0);
    i.stage1 = vec4<f32>(modes.y, modes.z, modes.w, 0.0);
    i.tex0 = tex0;
    i.tex1 = tex1;
    i.vertex_color = vertex_color;
    i.has_vertex_color = true;
    i.anim_tint = anim_tint;
    i.instance = instance;
    i.highlight = highlight;
    i.alpha_ref = alpha_ref;
    return wow_model_surface(i);
}
