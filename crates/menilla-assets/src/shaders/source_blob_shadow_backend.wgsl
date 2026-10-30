// Source DECAL_WORLD_CLIP + unlit BLEND_MULTIPLY. No per-draw gamma decode.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
struct BlobVertex {
    @builtin(position) @invariant position:vec4<f32>,
    @location({{ loc.next() }}) uv:vec2<f32>,
    @location({{ loc.next() }}) color:vec4<f32>,
    @location({{ loc.next() }}) view_z:f32,
};
@vertex fn vs_main(in:VertexInput)->BlobVertex {
    var out:BlobVertex;
    // Already rebased world vertices. The node holds only the sort/cull anchor:
    // applying its model matrix would change coplanarity with world receivers.
$$ if UNJITTERED_DEPTH
    out.position=u_render_state.unjittered_view_projection*vec4<f32>(in.position.xyz,1.0);
$$ else
    out.position=u_render_state.view_projection*vec4<f32>(in.position.xyz,1.0);
$$ endif
    out.view_z=-(u_render_state.view_matrix*vec4<f32>(in.position.xyz,1.0)).z;
    out.uv=in.uv;out.color=in.color;
    return out;
}
{$ include 'core/fragment_output' $}
@fragment fn fs_main(in:BlobVertex)->FragmentOutput {
    if u_material.runtime.x>0.0 && in.view_z>u_material.runtime.x { discard; }
    let c=textureSampleBias(t_map,s_map,in.uv,u_material.runtime.y)*in.color;
    return pack_fragment_output(vec4<f32>(c.rgb*c.a,c.a));
}
