// Pinned benilla-assets/shaders/wdl.wgsl; Myth bindings and output layout only.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
{{ vertex_input_code }}
{{ binding_code }}
{{ scene_lighting_structs }}
$$ if USE_GPU_SCENE is defined
{$ include 'modules/gpu_scene_transform' $}
$$ endif
const WDL_OVERLAP:f32=33.0;
const WDL_DEPTH_PUSH:f32=0.999;
struct WdlVsOut {
 @builtin(position) @invariant clip_position:vec4<f32>,
 @location({{ loc.next() }}) world_position:vec4<f32>,
$$ if HAS_VELOCITY_TARGET is defined
 @location({{ loc.next() }}) current_clip:vec4<f32>,
 @location({{ loc.next() }}) previous_clip:vec4<f32>,
$$ endif
};
@vertex
$$ if USE_GPU_SCENE is defined
fn vs_main(in:VertexInput,@builtin(instance_index) instance_index:u32)->WdlVsOut {
 let slot=st_gpu_scene_visible_instances[instance_index].slot;
 let model_world=st_gpu_scene_instances[slot].world_matrix;
$$ if HAS_VELOCITY_TARGET is defined
 let previous_world=st_gpu_scene_instances[slot].previous_world_matrix;
$$ endif
$$ else
fn vs_main(in:VertexInput)->WdlVsOut { let model_world=u_model.world_matrix;
$$ if HAS_VELOCITY_TARGET is defined
 let previous_world=u_model.previous_world_matrix;
$$ endif
$$ endif
 var out:WdlVsOut; out.world_position=model_world*vec4<f32>(in.position.xyz,1.0);
$$ if UNJITTERED_DEPTH
 out.clip_position=u_render_state.unjittered_view_projection*out.world_position;
$$ else
 out.clip_position=u_render_state.view_projection*out.world_position;
$$ endif
$$ if HAS_VELOCITY_TARGET is defined
 out.current_clip=u_render_state.unjittered_view_projection*out.world_position;
 out.previous_clip=u_render_state.prev_unjittered_view_projection*previous_world*vec4<f32>(in.position.xyz,1.0);
$$ endif
 return out;
}
struct WdlFsOut {
 @builtin(frag_depth) depth:f32,
$$ if IS_PREPASS
$$ if OUTPUT_NORMAL
 @location(0) normal:vec4<f32>,
$$ endif
$$ if OUTPUT_FEATURE_ID
$$ if OUTPUT_NORMAL
 @location(1) feature_id:vec2<u32>,
$$ else
 @location(0) feature_id:vec2<u32>,
$$ endif
$$ endif
$$ if HAS_VELOCITY_TARGET is defined
$$ if OUTPUT_NORMAL and OUTPUT_FEATURE_ID
 @location(2) velocity:vec4<f32>,
$$ elif OUTPUT_NORMAL or OUTPUT_FEATURE_ID
 @location(1) velocity:vec4<f32>,
$$ else
 @location(0) velocity:vec4<f32>,
$$ endif
$$ endif
$$ else
 @location(0) color:vec4<f32>,
$$ if HAS_MRT_SPECULAR_DATA is defined
 @location(1) specular_data:vec4<f32>,
$$ endif
$$ if HAS_MRT_MATERIAL_DATA is defined and HAS_MRT_SPECULAR_DATA is defined
 @location(2) material_data:vec4<f32>,
$$ elif HAS_MRT_MATERIAL_DATA is defined
 @location(1) material_data:vec4<f32>,
$$ endif
$$ if HAS_MRT_REFLECTION_DATA is defined
 @location(3) reflectance_data:vec4<f32>, @location(4) indirect_specular_data:vec4<f32>,
$$ endif
$$ endif
};
$$ if HAS_VELOCITY_TARGET is defined
// Generic Myth temporal attachment contract; does not alter the source hull.
fn temporal_motion(current:vec4<f32>,previous:vec4<f32>)->vec4<f32>{
 if(current.w<=0.000001 || previous.w<=0.000001 || previous.z<=0.0 || previous.z>previous.w || any(abs(previous.xy)>vec2<f32>(previous.w*3.0))){return vec4<f32>(2.0,2.0,0.0,0.0);}
 let velocity=(current.xy/current.w-previous.xy/previous.w)*vec2<f32>(0.5,-0.5);
 return vec4<f32>(clamp(velocity,vec2<f32>(-2.0),vec2<f32>(2.0)),previous.z/previous.w,1.0);
}
$$ endif
@fragment fn fs_main(in:WdlVsOut)->WdlFsOut {
 let eye_z=-(u_render_state.view_matrix*vec4<f32>(in.world_position.xyz,1.0)).z;
 let farclip=u_material.fog_params.w;
 if(farclip>0.0 && eye_z<farclip-WDL_OVERLAP){discard;}
 var rgb=vec3<f32>(1.0);if(u_material.fog_color.w>0.5){rgb=u_material.fog_color.xyz;}
 var out:WdlFsOut;
$$ if IS_PREPASS
$$ if OUTPUT_NORMAL
 // The pinned WDL mesh publishes the constant world-up normal.
 let normal=normalize((u_render_state.view_matrix*vec4<f32>(0.0,1.0,0.0,0.0)).xyz);
 out.normal=vec4<f32>(normal*0.5+0.5,1.0);
$$ endif
$$ if OUTPUT_FEATURE_ID
 out.feature_id=vec2<u32>(0u);
$$ endif
$$ if HAS_VELOCITY_TARGET is defined
 out.velocity=temporal_motion(in.current_clip,in.previous_clip);
$$ endif
$$ else
 out.color=vec4<f32>(rgb,1.0);
$$ endif
 var depth=in.clip_position.z;
 if(farclip>0.0){let wall=u_render_state.projection_matrix*vec4<f32>(0.0,0.0,-farclip,1.0);depth=min(depth,wall.z/wall.w*WDL_DEPTH_PUSH);}
 out.depth=depth;
$$ if not IS_PREPASS
$$ if HAS_MRT_SPECULAR_DATA is defined
 out.specular_data=vec4<f32>(0.0);
$$ endif
$$ if HAS_MRT_MATERIAL_DATA is defined
 out.material_data=vec4<f32>(rgb,1.0);
$$ endif
$$ if HAS_MRT_REFLECTION_DATA is defined
 out.specular_data.a=2.0;out.reflectance_data=vec4<f32>(0.0);out.indirect_specular_data=vec4<f32>(0.0,0.0,0.0,2.0);
$$ endif
$$ endif
 return out;
}
