// Pinned benilla liquid.wgsl, 7a403d0506fc4958f9aedb1f358d8032e3720240.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
// Arithmetic/branch order unchanged. Myth bindings, vertex IO and pass wrappers only.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif
fn liquid_camera_view() -> mat4x4<f32> {
    $$ if SHADOW_PASS
    return u_shadow_light.main_view;
    $$ else
    return u_render_state.view_matrix;
    $$ endif
}
struct LiquidVsOut {
    @builtin(position) @invariant position: vec4<f32>,
    @location({{ loc.next() }}) world_position: vec4<f32>,
    @location({{ loc.next() }}) world_normal: vec3<f32>,
    @location({{ loc.next() }}) uv: vec2<f32>,
    @location({{ loc.next() }}) depth: f32,
    // The sun sheen, per vertex and interpolated, as the reference's fixed-function stage does.
    @location({{ loc.next() }}) secondary_vtx: vec3<f32>,
    // A WMO interior pool's `MOMT.diffColor`, as its reference vertex carries; white elsewhere.
    @location({{ loc.next() }}) vcolor: vec4<f32>,
    // `MeshTag` bit 30: the room's per-frame interior-fog gate, the reference's `[0xca7f00]`.
    @location({{ loc.next() }}) @interpolate(flat) room_fog: u32,
    $$ if HAS_VELOCITY_TARGET is defined
    @location({{ loc.next() }}) curr_unjittered_clip_position: vec4<f32>,
    @location({{ loc.next() }}) prev_clip_position: vec4<f32>,
    $$ endif
}

// Sun sheen (`secondary`): the Blinn highlight `light_spec.rgb · (N·H)^shininess`.
fn sun_sheen(world_normal: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    let n = normalize(world_normal);
    let to_light = -normalize(st_source_frame[2].xyz);
    // Local viewer, per vertex: the reference sets `GL_LIGHT_MODEL_LOCAL_VIEWER = 1` at `0x59cf89`.
    let to_view = normalize(u_render_state.camera_position.xyz - world_pos);
    let half_v = normalize(to_light + to_view);
    let ndoth = max(dot(n, half_v), 0.0);
    // No `N·L > 0` specular gate: the sun stays between +20° and +37° (`DayNight::SetDirection`),
    // so N·L on the flat up normal is always > 0. Shininess is water's own (6.0, `[0x8102e8]`) and
    // material specular is white (`SetRenderState(3, 0xffffffff)`). The reference's specular light
    // colour (`CGLight+0x48` to `glLightfv(GL_SPECULAR)`) is not pinned; row 9 stands in for it.
    return st_source_frame[3].rgb * pow(ndoth, max(u_material.kind.w, 1.0));
}

fn anim_time() -> f32 {
    let time = select(u_material.runtime.x, st_liquid_clock[0], u_material.use_world_clock != 0u);
    return u_material.anim.w * time;
}

// The 24 fps flip, 30 frames over 1.25 s (`0x68aac0`), floored to a whole frame.
fn frame_layer() -> i32 {
    return i32(floor(anim_time() * 24.0) % max(u_material.anim.y, 1.0));
}

fn apply_scroll(uv: vec2<f32>) -> vec2<f32> {
    // Magma/slime scroll (liquid nibbles 6/7): the reference's stage-0 texture matrix (`0x6b68f0`,
    // pushed at `0x6b6ae3`) translates v by `fmod(t, 10) · 0.1` (rate `[0x801620]`, period
    // `[0x80e5a0]`), continuously; its phase is machine uptime, so only rate and period match.
    // REPEAT wrapping hides the reset.
    return vec2<f32>(uv.x, uv.y + u_material.anim.z * fract(anim_time() / 10.0));
}

// Planar eye-Z GL_LINEAR fog in gamma space, as terrain.wgsl; GL_FOG defaults on (`0x593bf0`) and
// no liquid pass turns it off. Block 1 (`+0x70/74/78`) is the scene fog (`0x66ff20`); block 2
// (`+0x80/84/88`) is the interior haze, eased toward the MFOG or zone target over about 4 s
// (`0x6cf054`). Only the WMO geometry pass (`0x6b51d9`/`0x6b51ea`) and the WMO liquid pass
// (`0x6b6323` to `0x6b6342`) submit block 2, under the room gate `[0xca7f00]`: `u_material.kind.z` is its
// static half (`MOGI & 0x48`), `room_fog` the per-frame half.
fn apply_fog(rgb: vec3<f32>, world_pos: vec3<f32>, room_fog: u32) -> vec3<f32> {
    var fog_color = st_source_frame[4];
    var fog_span = st_source_frame[5].xy;
    if (u_material.kind.z > 0.5 && room_fog != 0u) {
        fog_color = st_source_frame[18];
        fog_span = st_source_frame[19].xy;
    }
    if (fog_color.w <= 0.5) {
        return rgb;
    }
    let eye_z = -(liquid_camera_view() * vec4<f32>(world_pos, 1.0)).z;
    let denom = max(fog_span.y - fog_span.x, 0.001);
    let factor = clamp((fog_span.y - eye_z) / denom, 0.0, 1.0);
    return mix(fog_color.xyz, rgb, factor);
}

@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in: VertexInput, @builtin(instance_index) instance_index: u32) -> LiquidVsOut {
    let slot = st_gpu_scene_visible_instances[instance_index].slot;
    let model_world = st_gpu_scene_instances[slot].world_matrix;
    let model_normal = gpu_scene_normal_matrix_from_inverse(st_gpu_scene_instances[slot].world_matrix_inverse);
    $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = st_gpu_scene_instances[slot].previous_world_matrix;
    $$ endif
$$ else
fn vs_main(in: VertexInput) -> LiquidVsOut {
    let model_world = u_model.world_matrix;
    let model_normal = u_model.normal_matrix;
    $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = u_model.previous_world_matrix;
    $$ endif
$$ endif
    var out: LiquidVsOut;
    out.world_position = model_world * vec4<f32>(in.position, 1.0);
    $$ if SHADOW_PASS
    out.position = u_shadow_light.view_projection * out.world_position;
    $$ elif IN_TRANSPARENT_PASS is defined or UNJITTERED_DEPTH
    out.position = u_render_state.unjittered_view_projection * out.world_position;
    $$ else
    out.position = u_render_state.view_projection * out.world_position;
    $$ endif
    out.world_normal = normalize(model_normal * in.normal);
    out.uv = in.uv;
    out.vcolor = in.color;
    out.depth = in.uv1.x;
    out.secondary_vtx = sun_sheen(out.world_normal, out.world_position.xyz);
    out.room_fog = select(0u, 0x40000000u, u_material.runtime.y > 0.5);
    $$ if HAS_VELOCITY_TARGET is defined
    out.curr_unjittered_clip_position = u_render_state.unjittered_view_projection * out.world_position;
    out.prev_clip_position = u_render_state.prev_unjittered_view_projection * previous_world * vec4<f32>(in.position,1.0);
    $$ endif
    return out;
}
// ── The ADT depth swatch ─────────────────────────────────────────────────────────────────────
//
// `0x68a830` fills an 8×64 texture, each row the same across its 8 columns, with an exact
// byte-space integer accumulator, `row(i) = c0 + floor(i * (c1 - c0) / 64)` for i = 0..63, so
// row 63 stops short of the deep endpoint. On the ocean (selector 0) the last row's HSV value is
// scaled by 0.9 (`0x68aa13`, `[0x8102ec]`), which `floor(0.9 * byte)` reproduces within 1/255,
// and its alpha is forced to 255 (`0x7bbec0`/`0x7bbec8`). Sampling is LINEAR, no mip, clamped
// (flags `0x201`), so V maps to texel `V*64 - 0.5` and the ocean darkening ramps over the last
// 1/64 of V. The WMO arms use the 256-entry ramp `0xca7f10` instead, which a plain lerp
// reproduces.
fn swatch_row(shallow: vec4<f32>, deep: vec4<f32>, i: f32, ocean: bool) -> vec4<f32> {
    // RGB endpoints are bytes already (`0x68a8fb`/`0x68a902`), so they round back exactly; alpha
    // endpoints are `LightParams` floats the reference quantizes with `floor(v*255)`.
    let c0 = vec4<f32>(round(shallow.rgb * 255.0), floor(shallow.w * 255.0));
    let c1 = vec4<f32>(round(deep.rgb * 255.0), floor(deep.w * 255.0));
    let row = c0 + floor(i * (c1 - c0) / 64.0);
    if ocean && i >= 63.0 {
        return vec4<f32>(floor(row.rgb * 0.9), 255.0) / 255.0;
    }
    return row / 255.0;
}

/// The swatch sampled at depth coord `v`, LINEAR across the two rows it falls between.
fn swatch_at(shallow: vec4<f32>, deep: vec4<f32>, v: f32, ocean: bool) -> vec4<f32> {
    let t = clamp(v * 64.0 - 0.5, 0.0, 63.0);
    let i0 = floor(t);
    return mix(
        swatch_row(shallow, deep, i0, ocean),
        swatch_row(shallow, deep, min(i0 + 1.0, 63.0), ocean),
        t - i0,
    );
}

fn liquid_surface(in: LiquidVsOut) -> vec4<f32> {
    if (u_material.runtime.z <= 0.5) { discard; }
    // The far-clip wall, as terrain and models: discard beyond `fog_params.w` (0 disables it).
    if (st_source_frame[5].w > 0.0) {
        let clip_z = -(liquid_camera_view() * vec4<f32>(in.world_position.xyz, 1.0)).z;
        if (clip_z > st_source_frame[5].w) {
            discard;
        }
    }

    // The animated frame; `u_material.runtime.w` is the render-scale LOD compensation, 0 at native.
    let detail = textureSampleBias(
        t_frames,
        s_frames,
        apply_scroll(in.uv),
        frame_layer(),
        u_material.runtime.w,
    );

    // Magma/slime: the sheet is the opaque body, unmodulated (the ADT vertex has no colour, the WMO
    // one is `0xffffffff`) and unlit (lighting off on both paths), but fogged.
    if (u_material.kind.x > 0.5) {
        return vec4<f32>(apply_fog(detail.rgb, in.world_position.xyz, in.room_fog), 1.0);
    }

    // V, from the authored depth byte CPU-side: clamp(byte/42) on river/lake (LUT `0xc81768`,
    // `0x68d790`, saturating near 5 yd), clamp(byte/255) on ocean (LUT `0xc7fcd8`,
    // `0x68d690`), both built in `0x68c4c0`. One V indexes colour and alpha alike.
    let depth = clamp(in.depth, 0.0, 1.0);
    var shallow = st_source_frame[13];
    var deep = st_source_frame[14];
    if (u_material.kind.y > 0.5) {
        shallow = st_source_frame[15];
        deep = st_source_frame[16];
    }
    // ---- The WMO water arms: opacity is the per-vertex authored byte through the zone's linear
    // alpha ramp, carried in `in.depth`.
    let vtx_alpha = mix(shallow.w, deep.w, depth);
    if (u_material.path.x > 1.5) {
        // ---- WMO interior (`0x6b6420`): fixed-function whatever the CVars (`[0xc9607c]` unread),
        // lighting off (`0x0e = 0`), fog on (`0x0f = 1`), combine preset `(0x1f, 3)`:
        //     rgb = clamp(Cf + Ct)      alpha = clamp(Af + At)
        // Cf is the pool's raw `MOMT.diffColor`; the vertex has no normal, so no sun and no sheen.
        // Preset 3 is `GL_ADD` through `GL_COMBINE` on both channels (`COMBINE_ALPHA` at
        // `0x85c2fc`), so the ripple adds to the pool's opacity rather than multiplying it.
        let body = clamp(in.vcolor.rgb + detail.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(
            apply_fog(body, in.world_position.xyz, in.room_fog),
            clamp(vtx_alpha + detail.a, 0.0, 1.0),
        );
    }
    if (u_material.path.x > 0.5) {
        // ---- WMO exterior (`0x6b6630`): `Shaders\Pixel\MapObjExtWater0.bls` (bound `0x6b6654`),
        // the shader leg of the `[0xc9607c]` gate:
        //     rgb = primary.rgb + detail.rgb + secondary·detail.a      alpha = primary.a
        // No `+0.25`, which is the ADT program's own. Lighting is on (`0x0e` never set), so
        // primary = band · clamp(ambient + diffuse·max(N·L, 0)), the band one flat colour for
        // every nibble: the deep river row, `LightIntBand` sub-17 (`water_river[1]`), an immediate
        // at `0x6b66be`. A DayNight slot is not a sub: `0x6d64d0` moves sub-8 out to `+0x4c`, so
        // the kernel's slot 16 is sub-17.
        let n_ext = normalize(in.world_normal);
        let to_light_ext = -normalize(st_source_frame[2].xyz);
        let primary_ext = clamp(
            st_source_frame[0].rgb + st_source_frame[1].rgb
                * max(dot(n_ext, to_light_ext), 0.0),
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        ) * deep.rgb;
        let rgb_ext = primary_ext + detail.rgb + in.secondary_vtx * detail.a;
        // Alpha is `fragment.color.primary` alone: the bound program bypasses the texture
        // environment, so the interior arm's `+ At` does not apply.
        return vec4<f32>(apply_fog(rgb_ext, in.world_position.xyz, in.room_fog), vtx_alpha);
    }

    // The ADT arm. `primary`: the lit white vertex.
    let n = normalize(in.world_normal);
    let to_light = -normalize(st_source_frame[2].xyz);
    let ndotl = max(dot(n, to_light), 0.0);
    let primary = clamp(
        st_source_frame[0].rgb + st_source_frame[1].rgb * ndotl,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    let secondary = in.secondary_vtx;

    // colorTex: the stage-0 depth swatch.
    let swatch = swatch_at(shallow, deep, depth, u_material.kind.y > 0.5);

    // The `ocean0_s.bls` combine.
    var rgb = primary * swatch.rgb + detail.rgb + (secondary + vec3<f32>(0.25)) * detail.a;

    // `colorTex.a`, over the same V as the colour: deeper water is more opaque.
    let alpha = swatch.w;

    rgb = apply_fog(rgb, in.world_position.xyz, in.room_fog);

    // Raw gamma out; alpha blends in gamma space like the reference's bytes.
    return vec4<f32>(rgb, alpha);
}
$$ if HAS_VELOCITY_TARGET is defined
fn temporal_motion(current: vec4<f32>, previous: vec4<f32>) -> vec4<f32> {
    if (current.w <= 0.000001 || previous.w <= 0.000001
        || previous.z <= 0.0 || previous.z > previous.w
        || any(abs(previous.xy) > vec2<f32>(previous.w * 3.0))) {
        return vec4<f32>(2.0, 2.0, 0.0, 0.0);
    }
    let velocity = (current.xy / current.w - previous.xy / previous.w) * vec2<f32>(0.5, -0.5);
    return vec4<f32>(clamp(velocity, vec2<f32>(-2.0), vec2<f32>(2.0)), previous.z / previous.w, 1.0);
}
$$ endif

$$ if IS_PREPASS or SHADOW_PASS
    $$ if OUTPUT_NORMAL
struct FragmentOutput {
    @location(0) normal: vec4<f32>,
        $$ if OUTPUT_FEATURE_ID is defined
    @location(1) feature_id: vec2<u32>,
        $$ endif
        $$ if HAS_VELOCITY_TARGET is defined
            $$ if OUTPUT_FEATURE_ID is defined
    @location(2) velocity: vec4<f32>,
            $$ else
    @location(1) velocity: vec4<f32>,
            $$ endif
        $$ endif
};
@fragment
fn fs_main(in: LiquidVsOut) -> FragmentOutput {
    let coverage = liquid_surface(in);
    var out: FragmentOutput;
    out.normal = vec4<f32>(normalize((u_render_state.view_matrix * vec4<f32>(in.world_normal, 0.0)).xyz) * 0.5 + 0.5, 1.0);
        $$ if OUTPUT_FEATURE_ID is defined
    out.feature_id = vec2<u32>(0u);
        $$ endif
        $$ if HAS_VELOCITY_TARGET is defined
    out.velocity = temporal_motion(in.curr_unjittered_clip_position, in.prev_clip_position);
        $$ endif
    return out;
}
    $$ elif HAS_VELOCITY_TARGET is defined
struct FragmentOutput { @location(0) velocity: vec4<f32>, };
@fragment
fn fs_main(in: LiquidVsOut) -> FragmentOutput {
    let coverage = liquid_surface(in);
    var out: FragmentOutput;
    out.velocity = temporal_motion(in.curr_unjittered_clip_position, in.prev_clip_position);
    return out;
}
    $$ else
@fragment
fn fs_main(in: LiquidVsOut) { let coverage = liquid_surface(in); }
    $$ endif
$$ else
{$ include 'core/fragment_output' $}
@fragment
fn fs_main(in: LiquidVsOut) -> FragmentOutput {
    return pack_fragment_output(liquid_surface(in));
}
$$ endif
