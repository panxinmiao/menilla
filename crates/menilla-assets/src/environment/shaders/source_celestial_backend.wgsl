// Pinned celestial.wgsl/star.wgsl, Myth bindings only. Gamma output.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif
struct CelestialVertex {
    @builtin(position) @invariant position:vec4<f32>,
    @location({{ loc.next() }}) uv:vec2<f32>,
    @location({{ loc.next() }}) world_position:vec4<f32>,
};
@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in:VertexInput,@builtin(instance_index) instance_index:u32)->CelestialVertex {
    let slot=st_gpu_scene_visible_instances[instance_index].slot;
    let model_world=st_gpu_scene_instances[slot].world_matrix;
$$ else
fn vs_main(in:VertexInput)->CelestialVertex {
    let model_world=u_model.world_matrix;
$$ endif
    var out:CelestialVertex;
    out.world_position=model_world*vec4<f32>(in.position.xyz,1.0);
    out.position=u_render_state.unjittered_view_projection*out.world_position;
    out.position.z=0.0;out.uv=in.uv;return out;
}
fn vertex_alpha(y:f32)->f32 {let ramp=y*u_material.fade.x;return select(u_material.fade.w,clamp(ramp,0.0,1.0),ramp<1.0);}
fn linear_to_srgb(c:vec3<f32>)->vec3<f32>{let lo=c*12.92;let hi=1.055*pow(max(c,vec3<f32>(0.0)),vec3<f32>(1.0/2.4))-0.055;return select(hi,lo,c<=vec3<f32>(0.0031308));}
{$ include 'core/fragment_output' $}
@fragment fn fs_main(in:CelestialVertex)->FragmentOutput {
    var texel=vec4<f32>(1.0);
    $$ if HAS_MAP
    texel=textureSample(t_map,s_map,in.uv);
    $$ endif
    let base=texel*u_material.tint;
    var a=base.a;
    if (u_material.star!=0u){return pack_fragment_output(vec4<f32>(vec3<f32>(a),a));}
    if (u_material.fade.z<0.5){
        let dir=normalize(in.world_position.xyz-u_render_state.camera_position.xyz);let y=dir.y;
        if (y<=0.0){a=0.0;}else{
            let y_bot=max(u_material.span.x,0.0);let a_bot=vertex_alpha(y_bot);let a_top=vertex_alpha(u_material.span.y);
            let t=clamp((y-y_bot)/max(u_material.span.y-y_bot,1e-6),0.0,1.0);a*=mix(a_bot,a_top,t);
        }
    }
    let gamma=linear_to_srgb(base.rgb);
    if(u_material.fade.z>=0.5){return pack_fragment_output(vec4<f32>(gamma*a*u_material.fade.y,0.0));}
    return pack_fragment_output(vec4<f32>(gamma*a*u_material.fade.y,a));
}
