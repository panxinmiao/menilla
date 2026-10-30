// Pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 terrain.wgsl.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
// Source arithmetic unchanged; Myth vertex, texture, camera and row bindings only.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif
struct TerrainVsOut {
    @builtin(position) @invariant position: vec4<f32>,
    @location({{ loc.next() }}) world_position: vec4<f32>,
    @location({{ loc.next() }}) uv: vec2<f32>,
    @location({{ loc.next() }}) uv_b: vec2<f32>,
    @location({{ loc.next() }}) color: vec4<f32>,
    @location({{ loc.next() }}) specular: vec3<f32>,
    @location({{ loc.next() }}) primary: vec3<f32>,
    @location({{ loc.next() }}) world_normal: vec3<f32>,
    $$ if HAS_VELOCITY_TARGET is defined
    @location({{ loc.next() }}) curr_unjittered_clip_position: vec4<f32>,
    @location({{ loc.next() }}) prev_clip_position: vec4<f32>,
    $$ endif
};
fn terrain_camera_view() -> mat4x4<f32> {
    $$ if SHADOW_PASS
    return u_shadow_light.main_view;
    $$ else
    return u_render_state.view_matrix;
    $$ endif
}
// Terrain's point-light candidacy half-width (yd): `w + 10`, `w` being the chunk's bounding-sphere
// radius `sqrt(2·16.666666² + (zExtent/2)²)`, 23.570166 on flat ground (constant at `0x68dfac`).
// This takes the flat `w` everywhere, so steep chunks gather slightly narrower than the reference;
// the lights that differ are 33 yd out or more, where att ≈ 0.02.
const TERRAIN_REACH: f32 = 33.570166;

// The dynamic point-light term. The reference commits at most three point lights per draw, the
// nearest by squared distance to the receiving unit, into GL slots 1-3; terrain's unit is the MCNK
// chunk, so `anchor` is its cell centre. Candidacy is a 20-yd spatial-hash sweep over
// `[floor((c - w - 10)/20), floor((c + w + 10)/20)]`, a Chebyshev box (`w` is `chunk+0x68`,
// copied at `0x71bc47`) of half-width `w + 10`, at least `TERRAIN_REACH`. A committed light is
// diffuse only (the ambient and specular slots are zeroed at `0x71c7e3`), falls off as
// `1/(0.7·d + 0.03·d²)` on the vertex normal, and has no distance cutoff. The M2 lane in
// wow_model.wgsl uses the packed per-light range: the lanes differ on purpose.
fn point_light_sum(P: vec3<f32>, N: vec3<f32>, anchor: vec3<f32>) -> vec3<f32> {
    let count = u32(st_source_frame[20].x);
    var sel = array<u32, 3>(0u, 0u, 0u);
    var sd = array<f32, 3>(1e30, 1e30, 1e30);
    for (var i = 0u; i < count; i = i + 1u) {
        let pos_range = st_source_frame[21u + 2u * i];
        let dv = pos_range.xyz - anchor;
        let d2 = dot(dv, dv);
        // The hash sweep is horizontal (the grid keys on WoW x/y = Bevy z/x) and has no vertical
        // bound; ranking below is the full 3-D distance, as `0x71bf90` does.
        if (max(abs(dv.x), abs(dv.z)) > TERRAIN_REACH) {
            continue;
        }
        if (d2 < sd[0]) {
            sd[2] = sd[1]; sel[2] = sel[1];
            sd[1] = sd[0]; sel[1] = sel[0];
            sd[0] = d2; sel[0] = i;
        } else if (d2 < sd[1]) {
            sd[2] = sd[1]; sel[2] = sel[1];
            sd[1] = d2; sel[1] = i;
        } else if (d2 < sd[2]) {
            sd[2] = d2; sel[2] = i;
        }
    }
    var sum = vec3<f32>(0.0);
    for (var s = 0u; s < 3u; s = s + 1u) {
        if (sd[s] > 9.9e29) {
            break;
        }
        let pos_range = st_source_frame[21u + 2u * sel[s]];
        let to_light = pos_range.xyz - P;
        let d = length(to_light);
        let atten = 1.0 / (0.7 * d + 0.03 * d * d);
        let nl = max(dot(N, to_light / max(d, 1e-4)), 0.0);
        sum += st_source_frame[21u + 2u * sel[s] + 1u].rgb * (atten * nl);
    }
    return sum;
}

// The MCNK chunk cell centre under a world point: the reference's light anchor, the chunk's world
// AABB centre `CMapChunk+0x5c..0x64` (written by `0x6b0e50`). The grid is fixed world-wide (chunk
// 533.33333/16 yd, half-extent 32 tiles) and symmetric, and WoW x/y are Bevy −z/−x, so snapping
// Bevy x/z lands on the same cells; wow_model.wgsl mirrors it for clutter.
// The anchor height is the vertex's own y, not the chunk's mid-height `(minH + maxH)/2`, so on
// relief one chunk's vertices can select different lights: the per-chunk constant is not plumbed
// to the vertex stage. On flat ground the two agree.
fn mcnk_cell_anchor(P: vec3<f32>) -> vec3<f32> {
    let cell = 533.33333 / 16.0;
    let half = 32.0 * 533.33333;
    let ix = floor((half + P.x) / cell);
    let iz = floor((half + P.z) / cell);
    return vec3<f32>((ix + 0.5) * cell - half, P.y, (iz + 0.5) * cell - half);
}


@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in: VertexInput, @builtin(instance_index) instance_index: u32) -> TerrainVsOut {
    let slot = st_gpu_scene_visible_instances[instance_index].slot;
    let model_world = st_gpu_scene_instances[slot].world_matrix;
    let model_normal = gpu_scene_normal_matrix_from_inverse(st_gpu_scene_instances[slot].world_matrix_inverse);
    $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = st_gpu_scene_instances[slot].previous_world_matrix;
    $$ endif
$$ else
fn vs_main(in: VertexInput) -> TerrainVsOut {
    let model_world = u_model.world_matrix;
    let model_normal = u_model.normal_matrix;
    $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = u_model.previous_world_matrix;
    $$ endif
$$ endif
    var out: TerrainVsOut;
    let world_pos = model_world * vec4<f32>(in.position.xyz, 1.0);
    out.world_position = world_pos;
    let absolute_position = world_pos.xyz + u_material.source_origin.xyz;
    let world_normal = model_normal * in.normal;
    out.world_normal = normalize(world_normal);
    $$ if SHADOW_PASS
    out.position = u_shadow_light.view_projection * world_pos;
    $$ elif IN_TRANSPARENT_PASS is defined or UNJITTERED_DEPTH
    out.position = u_render_state.unjittered_view_projection * world_pos;
    $$ else
    out.position = u_render_state.view_projection * world_pos;
    $$ endif
    $$ if HAS_VELOCITY_TARGET is defined
    out.curr_unjittered_clip_position = u_render_state.unjittered_view_projection * world_pos;
    out.prev_clip_position = u_render_state.prev_unjittered_view_projection * previous_world * vec4<f32>(in.position.xyz, 1.0);
    $$ endif
    out.uv = in.uv;
    out.uv_b = in.uv1;
    out.color = in.color;
    $$ if SHADOW_PASS
    out.specular = vec3<f32>(0.0);
    out.primary = vec3<f32>(1.0);
    $$ else
    let n = normalize(world_normal);
    let l = -normalize(st_source_frame[2].xyz);
    let v = normalize(u_render_state.camera_position.xyz - out.world_position.xyz);
    let h = normalize(l + v);
    let ndoth = max(dot(n, h), 0.0);
    out.specular = clamp(st_source_frame[3].rgb * pow(ndoth, st_source_frame[3].w), vec3<f32>(0.0), vec3<f32>(1.0));
    let ndotl = max(dot(n, l), 0.0);
    let points = point_light_sum(absolute_position, n, mcnk_cell_anchor(absolute_position));
    out.primary = clamp(st_source_frame[0].rgb + st_source_frame[1].rgb * ndotl + points, vec3<f32>(0.0), vec3<f32>(1.0));
    $$ endif
    return out;
}
fn terrain_surface(in: TerrainVsOut) -> vec4<f32> {
    if (u_material.enabled == 0u) { discard; }
    // The far-clip wall: the reference clips the detailed world per pixel at its far plane
    // (`farclip`, about 777 yd). Discard beyond `fog_params.w` (0 disables) on planar eye-Z.
    if (st_source_frame[5].w > 0.0) {
        let clip_z = -(terrain_camera_view() * vec4<f32>(in.world_position.xyz, 1.0)).z;
        if (clip_z > st_source_frame[5].w) {
            discard;
        }
    }

    // Per-chunk array indices baked per vertex, COLOR the 4 layers and UV1.x the alpha; constant
    // across a chunk, so they interpolate back to the integer.
    let li = vec4<i32>(round(in.color));
    let ai = i32(round(in.uv_b.x));

    let tiled = in.uv * u_material.params.x;
    // `.a` is the `_s` texture's sheen mask, 0 without an `_s`. `u_material.mip_bias` undoes the coarser
    // mip a render scale below 1 picks; the alpha and shadow arrays have one mip, so only the
    // layers take it.
    let s0 = textureSampleBias(t_layers, s_layers, tiled, li.x, u_material.mip_bias);
    let s1 = textureSampleBias(t_layers, s_layers, tiled, li.y, u_material.mip_bias);
    let s2 = textureSampleBias(t_layers, s_layers, tiled, li.z, u_material.mip_bias);
    let s3 = textureSampleBias(t_layers, s_layers, tiled, li.w, u_material.mip_bias);
    // The alpha and shadow maps (one untiled 64² grid per chunk) share the layers' repeat sampler,
    // so a linear footprint at a chunk edge would wrap to the far edge; a half-texel inset clamps.
    let auv = clamp(in.uv, vec2<f32>(0.5 / 64.0), vec2<f32>(1.0 - 0.5 / 64.0));
    let a = textureSample(t_alpha, s_layers, auv, ai);

    var color = s0.rgb;
    color = mix(color, s1.rgb, a.r);
    color = mix(color, s2.rgb, a.g);
    color = mix(color, s3.rgb, a.b);

    // The sheen mask, blended with the colour's splat weights (the fragment program's
    // `secondary · texture[0].w`).
    var specmask = s0.a;
    specmask = mix(specmask, s1.a, a.r);
    specmask = mix(specmask, s2.a, a.g);
    specmask = mix(specmask, s3.a, a.b);

    let primary = in.primary;

    // MCSH baked shadow. With `pixelShaders` and `specular` on, terrain is one pass through
    // `terrainp_s.bls`, which reads the MCSH bit from the blend texture's alpha (1 lit, 0 shadowed)
    // and uses it twice, below; with them off the reference draws a separate ambient-tint overlay.
    // Our `t_shadow` is 255 shadowed, 0 lit; a chunk with no MCSH map (`uv_b.y < 0`) is lit.
    var shadow_lit = 1.0;
    let si = in.uv_b.y;
    // Chunk indices are vertex inputs; evaluate the original UV derivatives before the branch.
    let shadow_dx = dpdx(auv);
    let shadow_dy = dpdy(auv);
    if (si >= 0.0) {
        let mcsh = textureSampleGrad(t_shadow, s_layers, auv, i32(round(si)), shadow_dx, shadow_dy).r;
        shadow_lit = 1.0 - mcsh;
    }

    // The `terrainp_s.bls` combine, then an LDR clamp:
    //   diffuse  = tex · primary · (0.3·shadow + 0.7)   (a flat −30% in shadow, no tint)
    //   specular = sheen · mask · shadow                 (none in shadow)
    let diffuse_term = color * primary * (0.3 * shadow_lit + 0.7);
    let spec_term = in.specular * specmask * shadow_lit;
    var tuned = clamp(diffuse_term + spec_term, vec3<f32>(0.0), vec3<f32>(1.0));

    // Gamma-space GL_LINEAR fog on planar eye-Z, as the reference computes `fogcoord`, not radial
    // distance. Per pixel matches its per-vertex fog, since a linear factor interpolates exactly.
    if (st_source_frame[4].w > 0.5) {
        let eye_z = -(terrain_camera_view() * vec4<f32>(in.world_position.xyz, 1.0)).z;
        let denom = max(st_source_frame[5].y - st_source_frame[5].x, 0.001);
        let factor = clamp((st_source_frame[5].y - eye_z) / denom, 0.0, 1.0);
        tuned = mix(st_source_frame[4].xyz, tuned, factor);
    }

    // Raw gamma out: the framebuffer holds gamma bytes and blends in gamma like the reference's;
    // the frame's one decode is the FFXGlow combine.
    return vec4<f32>(tuned, 1.0);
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
fn fs_main(in: TerrainVsOut) -> FragmentOutput {
    let coverage = terrain_surface(in);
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
fn fs_main(in: TerrainVsOut) -> FragmentOutput {
    let coverage = terrain_surface(in);
    var out: FragmentOutput;
    out.velocity = temporal_motion(in.curr_unjittered_clip_position, in.prev_clip_position);
    return out;
}
    $$ else
@fragment
fn fs_main(in: TerrainVsOut) { let coverage = terrain_surface(in); }
    $$ endif
$$ else
{$ include 'core/fragment_output' $}
@fragment
fn fs_main(in: TerrainVsOut) -> FragmentOutput {
    return pack_fragment_output(terrain_surface(in));
}
$$ endif
