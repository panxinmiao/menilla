// Pinned cloud.wgsl; only Myth vertex/bind-group envelope is substituted.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif
struct CloudVertex {
    @builtin(position) @invariant position:vec4<f32>,
    @location({{ loc.next() }}) uv:vec2<f32>,
    @location({{ loc.next() }}) color:vec4<f32>,
};
@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in:VertexInput,@builtin(instance_index) instance_index:u32)->CloudVertex {
    let slot=st_gpu_scene_visible_instances[instance_index].slot;
    let model_world=st_gpu_scene_instances[slot].world_matrix;
$$ else
fn vs_main(in:VertexInput)->CloudVertex {
    let model_world=u_model.world_matrix;
$$ endif
    var out:CloudVertex;
    out.position=u_render_state.unjittered_view_projection*model_world*vec4<f32>(in.position.xyz,1.0);
    out.position.z=0.0;
    out.uv=in.uv;
    out.color=in.color;
    return out;
}
{$ include 'core/fragment_output' $}
@fragment fn fs_main(in:CloudVertex)->FragmentOutput {
    let texel=textureSample(t_map,s_map,in.uv);
    let a=texel.a*in.color.a;
    return pack_fragment_output(vec4<f32>(texel.rgb * a,a));
}
