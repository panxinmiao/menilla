// Myth bindings only. Source surface arithmetic is in model_surface_source.wgsl.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif

struct SurfaceVertex {
    @builtin(position) @invariant position: vec4<f32>,
    @location({{ loc.next() }}) @interpolate(flat) cell_word: u32,
    @location({{ loc.next() }}) uv: vec2<f32>,
    @location({{ loc.next() }}) stage1_uv: vec2<f32>,
    @location({{ loc.next() }}) color: vec4<f32>,
    @location({{ loc.next() }}) world_normal: vec3<f32>,
    $$ if WOW_SOURCE_LIGHTING is defined
    @location({{ loc.next() }}) world_position: vec3<f32>,
    @location({{ loc.next() }}) primary: vec3<f32>,
    $$ endif
    $$ if HAS_VELOCITY_TARGET is defined
    @location({{ loc.next() }}) curr_unjittered_clip_position: vec4<f32>,
    @location({{ loc.next() }}) prev_clip_position: vec4<f32>,
    $$ endif
};

// Existing GX word/record ABI, carried by native Geometry attributes.
fn cell_tag(word:u32)->u32 {
    let record=st_cell_items[word&65535u];
    let interior=(word&8388608u)!=0u;
    let payload=select((record.w>>15u)&255u,(record.w>>1u)&8191u,interior);
    var tag=(u_material.source_tag&0x8000003fu)|(payload<<6u);
    if ((record.w&16384u)!=0u) {tag|=0x40000000u;}
    return tag;
}
fn cell_vertex_color(color:vec4<f32>,word:u32)->vec4<f32> {
    return select(vec4<f32>(1.0),color,(word&134217728u)!=0u);
}

@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in: VertexInput, @builtin(instance_index) instance_index: u32) -> SurfaceVertex {
$$ else
fn vs_main(in: VertexInput) -> SurfaceVertex {
$$ endif
    var out: SurfaceVertex;
    out.cell_word=in.gx_word;
    if ((st_cell_items[in.gx_word&65535u].w&1u)!=0u) {
        out.position=vec4<f32>(0.0,0.0,2.0,1.0); return out;
    }
    var local_pos = vec4<f32>(in.position.xyz, 1.0);
    var local_normal = vec3<f32>(0.0, 1.0, 0.0);
    $$ if HAS_NORMAL
    local_normal = in.normal;
    $$ endif
    $$ if HAS_VELOCITY_TARGET is defined
    var prev_local_pos = local_pos;
    $$ endif
    // Native M2s have only skeletal deformation, no Myth morph targets. Keep
    // normals on the depth lane too: reflection UVs participate in coverage.
    $$ if HAS_SKINNING and SUPPORT_SKINNING
    let bone_mat = in.weights.x * st_skins[in.joints.x]
        + in.weights.y * st_skins[in.joints.y]
        + in.weights.z * st_skins[in.joints.z]
        + in.weights.w * st_skins[in.joints.w];
    local_pos = bone_mat * local_pos;
    local_normal = wow_skin_normals(bone_mat, local_normal);
        $$ if HAS_VELOCITY_TARGET is defined
    let prev_bone_mat = in.weights.x * st_prev_skins[in.joints.x]
        + in.weights.y * st_prev_skins[in.joints.y]
        + in.weights.z * st_prev_skins[in.joints.z]
        + in.weights.w * st_prev_skins[in.joints.w];
    prev_local_pos = prev_bone_mat * prev_local_pos;
        $$ endif
    $$ endif
    $$ if USE_GPU_SCENE is defined
    let slot = st_gpu_scene_visible_instances[instance_index].slot;
    let model_world = st_gpu_scene_instances[slot].world_matrix;
    let model_normal = gpu_scene_normal_matrix_from_inverse(st_gpu_scene_instances[slot].world_matrix_inverse);
        $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = st_gpu_scene_instances[slot].previous_world_matrix;
        $$ endif
    $$ else
    let model_world = u_model.world_matrix;
    let model_normal = u_model.normal_matrix;
        $$ if HAS_VELOCITY_TARGET is defined
    let previous_world = u_model.previous_world_matrix;
        $$ endif
    $$ endif
    let world_pos = model_world * local_pos;
    out.world_normal = wow_normalize(model_normal * local_normal);
    $$ if WOW_SOURCE_LIGHTING is defined
    out.world_position = world_pos.xyz;
    var point_lit = vec4<f32>(0.0);
    if (u_material.source_enabled != 0u && u_material.model_flags.x <= 0.5 && (in.gx_word&8388608u)==0u) {
        let absolute_position = world_pos.xyz + u_material.source_origin.xyz;
        var anchor = in.gx_anchor;
        if (u_material.clutter_fade.w > 0.5) { anchor = wow_mcnk_cell_anchor(absolute_position); }
        point_lit = wow_point_light_sum(absolute_position, out.world_normal, anchor);
    }
    $$ endif
    $$ if SHADOW_PASS
    out.position = u_shadow_light.view_projection * world_pos;
    $$ else
    $$ if IN_TRANSPARENT_PASS is defined or UNJITTERED_DEPTH
    let clip_from_view = u_render_state.unjittered_projection_matrix;
    $$ else
    let clip_from_view = u_render_state.projection_matrix;
    $$ endif
    $$ if WOW_SOURCE_LIGHTING is defined
    if (u_material.model_flags.x > 0.5) {
        // fixed631 wow_model.wgsl:535-571, WMO lane. The host rebases its
        // scene, so reconstruct the source frame/camera origins separately;
        // do not mix a ~9k-yard translation into the local vertex product.
        var frame_from_local = model_world;
        frame_from_local[3] = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        let frame_origin = model_world[3].xyz + u_material.source_origin.xyz;
        let camera_absolute = u_render_state.camera_position + u_material.source_origin.xyz;
        let p_cam = (frame_from_local * local_pos).xyz + (frame_origin - camera_absolute);
        let view_rot = mat3x3<f32>(
            u_render_state.view_matrix[0].xyz,
            u_render_state.view_matrix[1].xyz,
            u_render_state.view_matrix[2].xyz,
        );
        out.position = clip_from_view * vec4<f32>(view_rot * p_cam, 1.0);
    } else {
    $$ endif
        $$ if IN_TRANSPARENT_PASS is defined or UNJITTERED_DEPTH
        out.position = u_render_state.unjittered_view_projection * world_pos;
        $$ else
        out.position = u_render_state.view_projection * world_pos;
        $$ endif
    $$ if WOW_SOURCE_LIGHTING is defined
    }
    $$ endif
    $$ endif
    $$ if WOW_SOURCE_LIGHTING is defined
    // Pinned source's WMO draw-order bias, in reverse-Z clip space.
    out.position.z *= 1.0 + u_material.sun_scale.y * 1.1920929e-7;
    if ((u32(u_material.modes.x) & 8192u) != 0u) { out.position.z = 0.0; }
    $$ endif
    $$ if HAS_VELOCITY_TARGET is defined
    out.curr_unjittered_clip_position = u_render_state.unjittered_view_projection * world_pos;
    out.prev_clip_position = u_render_state.prev_unjittered_view_projection * previous_world * prev_local_pos;
    $$ endif
    out.uv = vec2<f32>(0.0);
    $$ if HAS_UV
    out.uv = in.uv;
    $$ endif
    out.stage1_uv = vec2<f32>(0.0);
    if ((u32(u_material.modes.x) & 4096u) != 0u || (u_material.modes.y > 0.5 && u_material.stage1_uv_offset.z < 0.5)) {
        $$ if SHADOW_PASS
        let camera_view = u_shadow_light.main_view;
        $$ else
        let camera_view = u_render_state.view_matrix;
        $$ endif
        let p_view = (camera_view * world_pos).xyz;
        let n_view = normalize((camera_view * vec4<f32>(out.world_normal, 0.0)).xyz);
        let env_uv = wow_env_uv(p_view, n_view);
        if (u_material.modes.y > 0.5 && u_material.stage1_uv_offset.z < 0.5) { out.stage1_uv = env_uv; }
        if ((u32(u_material.modes.x) & 4096u) != 0u) { out.uv = env_uv; }
    }
    $$ if HAS_UV1
    if (u_material.stage1_uv_offset.z > 0.5) { out.stage1_uv = in.uv1; }
    $$ endif
    out.color = vec4<f32>(1.0);
    $$ if HAS_COLOR
    out.color = cell_vertex_color(in.color,in.gx_word);
    $$ endif
    $$ if WOW_SOURCE_LIGHTING is defined
    var lighting: WowLightingInput;
    for (var row = 0u; row < 21u; row += 1u) { lighting.header[row] = st_source_frame[row]; }
    lighting.model_flags = u_material.model_flags;
    lighting.model_flags.z=select(0.0,1.0,(in.gx_word&8388608u)!=0u);
    lighting.sun_scale = u_material.sun_scale;
    lighting.tint = u_material.tint;
    lighting.sidn = u_material.sidn;
    lighting.clutter_fade = u_material.clutter_fade;
    lighting.tag = cell_tag(in.gx_word);
    if ((lighting.model_flags.z > 0.5 && lighting.model_flags.x <= 0.5) || lighting.sun_scale.x >= 1.5) {
        let probe_slot = (lighting.tag >> 6u) & 0x1fffu;
        for (var row = 0u; row < 7u; row += 1u) { lighting.probe[row] = st_source_probes[probe_slot * 7u + row]; }
    }
    lighting.vertex_color = out.color * u_material.color;
    lighting.anim_tint = u_material.tint.rgb;
    lighting.instance = u_material.instance;
    lighting.highlight = u_material.highlight.rgb;
    if ((lighting.tag & 0x80000000u) != 0u) { lighting.highlight = lighting.header[0].rgb; }
    lighting.normal = out.world_normal;
    lighting.point_lit = point_lit;
    out.primary = wow_vertex_primary(lighting);
    $$ endif
    return out;
}

fn surface(in: SurfaceVertex) -> vec4<f32> {
    if ((st_cell_items[in.cell_word&65535u].w&1u)!=0u) {discard;}
    var uv = in.uv;
    if ((u32(u_material.modes.x) & 4096u) == 0u) {
        let uv_t = uv + u_material.uv_offset.xy;
        let affine = u_material.uv_affine;
        let d = (uv_t - vec2<f32>(0.5)) * vec2<f32>(1.0 + affine.z, 1.0 + affine.w);
        let c = 1.0 + affine.x;
        uv = vec2<f32>(0.5 + d.x * c - d.y * affine.y, 0.5 + d.x * affine.y + d.y * c);
    }
    var tex0 = vec4<f32>(1.0);
    $$ if HAS_MAP
    tex0 = textureSample(t_map, s_map, uv);
    $$ endif
    var tex1 = vec4<f32>(1.0);
    $$ if HAS_STAGE1_MAP
    var uv1 = in.stage1_uv;
    if (u_material.stage1_uv_offset.z > 0.5) {
        uv1 = wow_uv_affine(uv1 + u_material.stage1_uv_offset.xy, u_material.stage1_uv_affine);
    }
    tex1 = textureSample(t_stage1_map, s_stage1_map, uv1);
    $$ endif
    $$ if WOW_SOURCE_LIGHTING is defined
    if (u_material.source_enabled == 0u) { discard; }
    var input: WowLightingInput;
    for (var row = 0u; row < 21u; row += 1u) { input.header[row] = st_source_frame[row]; }
    input.model_flags = u_material.model_flags;
    input.model_flags.z=select(0.0,1.0,(in.cell_word&8388608u)!=0u);
    input.sun_scale = u_material.sun_scale;
    input.tint = u_material.tint;
    input.sidn = u_material.sidn;
    input.clutter_fade = vec4<f32>(u_material.clutter_fade.xy, u_material.modes.x, u_material.clutter_fade.w);
    input.stage1 = vec4<f32>(u_material.modes.yzw, 0.0);
    input.tag = cell_tag(in.cell_word);
    input.tex0 = tex0;
    input.tex1 = tex1;
    input.vertex_color = cell_vertex_color(in.color,in.cell_word) * u_material.color;
    input.has_vertex_color = (in.cell_word&134217728u)!=0u;
    if (!input.has_vertex_color) {input.tex0.a *= u_material.color.a;}
    input.anim_tint = u_material.tint.rgb;
    input.instance = u_material.instance;
    input.highlight = u_material.highlight.rgb;
    if ((input.tag & 0x80000000u) != 0u) { input.highlight = input.header[0].rgb; }
    input.primary = in.primary;
    $$ if SHADOW_PASS
    input.eye_depth = -(u_shadow_light.main_view * vec4<f32>(in.world_position, 1.0)).z;
    $$ else
    input.eye_depth = -(u_render_state.view_matrix * vec4<f32>(in.world_position, 1.0)).z;
    $$ endif
    input.alpha_ref = u_material.alpha_test;
    return wow_model_surface(input);
    $$ else
    let result = wow_fullbright_surface(tex0, tex1, in.color * u_material.color,
        u_material.tint.rgb, u_material.instance, u_material.highlight.rgb, u_material.modes, u_material.alpha_test);
    return result;
    $$ endif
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
fn fs_main(in: SurfaceVertex) -> FragmentOutput {
    let coverage = surface(in);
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
fn fs_main(in: SurfaceVertex) -> FragmentOutput {
    let coverage = surface(in);
    var out: FragmentOutput;
    out.velocity = temporal_motion(in.curr_unjittered_clip_position, in.prev_clip_position);
    return out;
}
    $$ else
@fragment
fn fs_main(in: SurfaceVertex) { let coverage = surface(in); }
    $$ endif
$$ else
{$ include 'core/fragment_output' $}
@fragment
fn fs_main(in: SurfaceVertex) -> FragmentOutput {
    return pack_fragment_output(surface(in));
}
$$ endif
