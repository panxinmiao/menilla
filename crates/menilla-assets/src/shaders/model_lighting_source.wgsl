// benilla 7a403d0506fc4958f9aedb1f358d8032e3720240, wow_model.wgsl fragment.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
// Resource-free adapter: the caller supplies sampled texels, the authored
// normal (not face-flipped), selected probe, and already-decoded instance data.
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
    point_lit: vec3<f32>,
    tag: u32,
    has_vertex_color: bool,
    eye_depth: f32,
    alpha_ref: f32,
}

fn wow_model_surface(i: WowLightingInput) -> vec4<f32> {
    if (i.header[5].w > 0.0 && i.eye_depth > i.header[5].w) { discard; }
    let bits = u32(i.clutter_fade.z);
    let is_wmo = i.model_flags.x > 0.5;
    let is_interior = i.model_flags.z > 0.5;
    let interior_prop = is_interior && !is_wmo;
    let is_clutter = i.clutter_fade.w > 0.5;
    let stage1_on = i.stage1.x > 0.5;
    let stage1_preset = u32(i.stage1.y);
    var base = i.tex0;
    if (i.has_vertex_color) { base *= i.vertex_color; }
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

    // The authored normal is deliberately not flipped on a back face.
    let n = wow_normalize(i.normal);
    let L = -normalize(i.header[2].xyz);
    let ndotl = max(dot(n, L), 0.0);
    let ambient = i.header[0].rgb;
    let direct = i.header[1].rgb;
    let lit_nl = clamp(ambient + direct * ndotl, vec3<f32>(0.0), vec3<f32>(1.0));
    let quad = vec4<f32>(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
    let n1 = vec4<f32>(n, 1.0);
    let x2y2 = n.x * n.x - n.y * n.y;
    let inst_shade = select(f32((i.tag >> 6u) & 0xffu) / 255.0, 0.0, interior_prop);
    let mat_shade = select(0.0, 1.0, i.sun_scale.x < 0.5);
    let shade_t = max(mat_shade, inst_shade);
    let mid_band = i.sun_scale.x >= 0.5 && i.sun_scale.x < 0.85;
    // Preserve this pin's explicit min(I, 1) deviation together with its ramp.
    let intensity = min(select(mix(2.5, 0.5, shade_t), 1.0, mid_band), 1.0);
    let sun_dc = i.header[17].yzw * intensity;
    let sun_lobe = vec3<f32>(
        i.header[6].w + sun_dc.x + intensity * (dot(i.header[6].xyz, n) + dot(i.header[9], quad) + i.header[12].x * x2y2),
        i.header[7].w + sun_dc.y + intensity * (dot(i.header[7].xyz, n) + dot(i.header[10], quad) + i.header[12].y * x2y2),
        i.header[8].w + sun_dc.z + intensity * (dot(i.header[8].xyz, n) + dot(i.header[11], quad) + i.header[12].z * x2y2),
    );
    let lit_doodad = clamp(sun_lobe, vec3<f32>(0.0), vec3<f32>(1.0));
    let lit_exterior = select(lit_nl, lit_doodad, i.header[2].w > 0.5 && !is_clutter && !is_wmo);
    let trans_a = select(1.0, i.vertex_color.a, i.has_vertex_color);
    let window_mid = 0.5 * (ambient + direct);
    let lit_window = clamp(window_mid + vec3<f32>(16.0 / 255.0) + window_mid * ndotl, vec3<f32>(0.0), vec3<f32>(1.0));
    let lit_int_base = select(lit_nl, lit_window, i.sidn.w > 0.5);
    var lit_wmo_interior = vec3<f32>(1.0);
    if (i.tint.w > 1.5) {
        lit_wmo_interior = mix(vec3<f32>(1.0), lit_int_base, trans_a);
    } else if (i.tint.w < 0.5) { lit_wmo_interior = lit_int_base; }
    let lit_m2_interior = clamp(vec3<f32>(
        dot(i.probe[0], n1) + dot(i.probe[3], quad) + i.probe[6].x * x2y2,
        dot(i.probe[1], n1) + dot(i.probe[4], quad) + i.probe[6].y * x2y2,
        dot(i.probe[2], n1) + dot(i.probe[5], quad) + i.probe[6].z * x2y2,
    ), vec3<f32>(0.0), vec3<f32>(1.0));
    let lit_interior = select(lit_m2_interior, lit_wmo_interior, is_wmo);
    let lit = select(select(lit_exterior, lit_interior, is_interior), lit_m2_interior, i.sun_scale.x >= 1.5);
    let albedo = base.rgb * i.anim_tint;
    var sidn_w = 1.0;
    if (is_interior && is_wmo) {
        if (i.tint.w > 1.5) { sidn_w = trans_a; }
        else if (i.tint.w > 0.5) { sidn_w = 0.0; }
    }
    let sidn_e = i.sidn.rgb * (i.header[17].x * sidn_w);
    var lit_rgb: vec3<f32>;
    if (is_wmo && i.has_vertex_color) {
        let vc = i.vertex_color.rgb;
        let primary = clamp(vc * (lit + i.point_lit) + sidn_e + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
        let tex = base.rgb / max(vc, vec3<f32>(1.0 / 255.0));
        lit_rgb = tex * i.tint.rgb * primary;
        if (is_interior && i.tint.w > 0.5 && i.tint.w < 1.5) {
            lit_rgb = clamp(tex * i.tint.rgb * vc * (1.0 + 4.0 * trans_a), vec3<f32>(0.0), vec3<f32>(1.0));
        }
    } else {
        let primary = clamp(i.instance.rgb * (lit + i.point_lit) + sidn_e + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
        lit_rgb = albedo * primary;
    }
    var unlit_rgb = albedo * i.instance.rgb;
    if (!is_wmo) {
        var unlit_c = i.anim_tint;
        var unlit_tex = base.rgb;
        if (i.has_vertex_color) {
            unlit_c = i.vertex_color.rgb * i.anim_tint;
            unlit_tex = base.rgb / max(i.vertex_color.rgb, vec3<f32>(1.0 / 255.0));
        }
        unlit_rgb = unlit_tex * clamp(unlit_c * i.instance.rgb + i.highlight, vec3<f32>(0.0), vec3<f32>(1.0));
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
