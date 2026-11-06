// benilla 63167449d89a65dfc4f62400cacb1bbf54d9f1ff, wow_model.wgsl.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
// Resource-free adapter: the vertex caller supplies the authored normal,
// selected probe and bound point-light count, then interpolates the primary.
// The fragment caller supplies that primary and the sampled texels.
// All RGB here is authored gamma. Decode only after the scene's blend/FFX pass.
struct WowLightingInput {
    header: array<vec4<f32>, 21>,
    probe: array<vec4<f32>, 7>,
    model_flags: vec4<f32>,
    clutter_fade: vec4<f32>,
    sun_scale: vec4<f32>,
    tint: vec4<f32>,
    sidn: vec4<f32>,
    stage1: vec4<f32>,
    tex0: vec4<f32>,
    tex1: vec4<f32>,
    vertex_color: vec4<f32>,
    anim_tint: vec3<f32>,
    instance: vec4<f32>,
    highlight: vec3<f32>,
    normal: vec3<f32>,
    point_lit: vec4<f32>,
    primary: vec3<f32>,
    tag: u32,
    has_vertex_color: bool,
    eye_depth: f32,
    alpha_ref: f32,
}

// The primary colour saturates at each vertex, as Model2.bls oD0 and FFP T&L do.
fn wow_vertex_primary(i: WowLightingInput) -> vec3<f32> {
    let is_wmo = i.model_flags.x > 0.5;
    let is_interior = i.model_flags.z > 0.5;
    let interior_prop = is_interior && !is_wmo;
    let is_clutter = i.clutter_fade.w > 0.5;
    // The authored normal is deliberately not flipped on a back face.
    let n = wow_normalize(i.normal);
    let L = -normalize(i.header[2].xyz);
    let ndotl = max(dot(n, L), 0.0);
    let ambient = i.header[0].rgb;
    let direct = i.header[1].rgb;
    let sum_nl = ambient + direct * ndotl;
    if (is_wmo) {
        let window_mid = 0.5 * (ambient + direct);
        let sum_window = min(window_mid + vec3<f32>(16.0 / 255.0), vec3<f32>(1.0)) + window_mid * ndotl;
        var sum_wmo = sum_nl;
        var sidn_w = 1.0;
        if (is_interior) {
            sum_wmo = select(sum_nl, sum_window, i.sidn.w > 0.5);
            if (i.tint.w > 0.5 && i.tint.w < 1.5) {
                sum_wmo = vec3<f32>(1.0);
                sidn_w = 0.0;
            }
        }
        let sidn_e = i.sidn.rgb * (i.header[17].x * sidn_w);
        return clamp(i.vertex_color.rgb * sum_wmo + sidn_e + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let c = i.vertex_color.rgb * i.anim_tint * i.instance.rgb;
    if (is_clutter) {
        return clamp(c * (sum_nl + i.point_lit.rgb) + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let quad = vec4<f32>(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
    let n1 = vec4<f32>(n, 1.0);
    let x2y2 = n.x * n.x - n.y * n.y;
    let inst_shade = select(f32((i.tag >> 6u) & 0xffu) / 255.0, 0.0, interior_prop);
    let mat_shade = select(0.0, 1.0, i.sun_scale.x < 0.5);
    let shade_t = max(mat_shade, inst_shade);
    let mid_band = i.sun_scale.x >= 0.5 && i.sun_scale.x < 0.85;
    let intensity = select(mix(2.5, 0.5, shade_t), 1.0, mid_band);
    let sun_dc = i.header[17].yzw * intensity;
    let sun_lobe = vec3<f32>(
        i.header[6].w + sun_dc.x + intensity * (dot(i.header[6].xyz, n) + dot(i.header[9], quad) + i.header[12].x * x2y2),
        i.header[7].w + sun_dc.y + intensity * (dot(i.header[7].xyz, n) + dot(i.header[10], quad) + i.header[12].y * x2y2),
        i.header[8].w + sun_dc.z + intensity * (dot(i.header[8].xyz, n) + dot(i.header[11], quad) + i.header[12].z * x2y2),
    );
    let e_probe = vec3<f32>(
        dot(i.probe[0], n1) + dot(i.probe[3], quad) + i.probe[6].x * x2y2,
        dot(i.probe[1], n1) + dot(i.probe[4], quad) + i.probe[6].y * x2y2,
        dot(i.probe[2], n1) + dot(i.probe[5], quad) + i.probe[6].z * x2y2,
    );
    let e_exterior = select(sum_nl, sun_lobe, i.header[2].w > 0.5);
    var e = select(e_exterior, e_probe, is_interior || i.sun_scale.x >= 1.5) + i.point_lit.rgb;
    // A bound point selects Model2.bls's MIN/MAX program even when it emits no light.
    if (i.point_lit.w > 0.5) {
        e = clamp(e, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return clamp(c * e + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn wow_model_surface(i: WowLightingInput) -> vec4<f32> {
    if (i.header[5].w > 0.0 && i.eye_depth > i.header[5].w) { discard; }
    let bits = u32(i.clutter_fade.z);
    let is_wmo = i.model_flags.x > 0.5;
    let is_interior = i.model_flags.z > 0.5;
    let is_clutter = i.clutter_fade.w > 0.5;
    let stage1_on = i.stage1.x > 0.5;
    let stage1_preset = u32(i.stage1.y);
    // RGB is the bare texel: the vertex colour already participated inside the clamp.
    var base = i.tex0;
    if (i.has_vertex_color) { base.a *= i.vertex_color.a; }
    if (is_wmo && i.has_vertex_color) { base.a = i.tex0.a; }
    if (is_clutter) {
        let u = (i.eye_depth - i.clutter_fade.x) / max(i.clutter_fade.y - i.clutter_fade.x, 0.001);
        base.a *= clamp((254.0 - 256.0 * u) / 255.0, 0.0, 252.0 / 255.0);
    }
    let tex0_alpha = base.a;
    if (stage1_on) { base.a = stage_alpha(stage1_preset, base.a, i.tex1.a); }
    if ((bits & 1024u) != 0u && base.a < 224.0 / 255.0) { discard; }
    if (base.a < i.alpha_ref) { discard; }
    let obj_fade = i.instance.a;
    var faded_alpha = base.a * obj_fade;
    if (i.stage1.z > 0.5) {
        faded_alpha = stage_alpha(u32(i.stage1.z) - 1u, obj_fade, tex0_alpha);
        if (stage1_on) { faded_alpha = stage_alpha(stage1_preset, faded_alpha, i.tex1.a); }
    }
    let albedo = base.rgb * i.vertex_color.rgb * i.anim_tint;
    var lit_rgb = base.rgb * i.primary;
    if (is_wmo) {
        lit_rgb = base.rgb * i.tint.rgb * i.primary;
        if (is_interior && i.tint.w > 1.5) {
            lit_rgb = base.rgb * i.tint.rgb * mix(i.vertex_color.rgb, i.primary, i.vertex_color.a);
        }
        if (i.has_vertex_color && is_interior && i.tint.w > 0.5 && i.tint.w < 1.5) {
            lit_rgb = clamp(base.rgb * i.tint.rgb * i.vertex_color.rgb * (1.0 + 4.0 * i.vertex_color.a), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }
    var unlit_rgb = albedo * i.instance.rgb;
    if (!is_wmo) {
        let unlit_c = i.vertex_color.rgb * i.anim_tint;
        unlit_rgb = base.rgb * clamp(unlit_c * i.instance.rgb + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    var rgb = select(lit_rgb, unlit_rgb, i.model_flags.w > 0.5);
    let is_mod = (bits & 128u) != 0u;
    let is_mod2x = (bits & 256u) != 0u;
    if ((is_mod || is_mod2x) && !is_wmo) { rgb = base.rgb; }
    if (stage1_on) { rgb = stage1_rgb(stage1_preset, rgb, i.tex1, obj_fade); }
    var fog_color = i.header[4];
    var fog_span = i.header[5].xy;
    if ((i.tag & 0x40000000u) != 0u) {
        fog_color = i.header[18];
        fog_span = i.header[19].xy;
    }
    let policy = (bits >> 4u) & 7u;
    if (fog_color.w > 0.5 && policy != 4u) {
        let factor = clamp((fog_span.y - i.eye_depth) / max(fog_span.y - fog_span.x, 0.001), 0.0, 1.0);
        var fog_rgb = fog_color.xyz;
        if (policy == 1u) { fog_rgb = vec3<f32>(0.0); }
        else if (policy == 2u) { fog_rgb = vec3<f32>(1.0); }
        else if (policy == 3u) { fog_rgb = vec3<f32>(0.50196078); }
        rgb = mix(fog_rgb, rgb, factor);
    }
    if ((bits & 4u) != 0u) { rgb *= faded_alpha; }
    if (is_mod || is_mod2x) {
        let identity = select(vec3<f32>(1.0), vec3<f32>(0.5), is_mod2x);
        rgb = mix(identity, rgb, obj_fade);
    }
    return vec4<f32>(rgb, select(faded_alpha, 1.0, (bits & 8u) != 0u));
}

// Exact inverse-transpose used by the source rig vertex stage. Keeping this
// separate also covers nonuniform bone transforms in an isolated GPU fixture.
fn wow_skin_normals(frame: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    let a = mat3x3<f32>(frame[0].xyz, frame[1].xyz, frame[2].xyz);
    let x = cross(a[1], a[2]);
    let y = cross(a[2], a[0]);
    let z = cross(a[0], a[1]);
    let det = dot(a[2], z);
    return wow_normalize(mat3x3<f32>(x / det, y / det, z / det) * normal);
}
