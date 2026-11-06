// M2 file-pane shader binding adapter. Surface arithmetic is the same pinned
// model_surface_source/model_lighting_source program used by world materials.
struct Params { rows:array<vec4<f32>,13> };
@group(0) @binding(0) var<uniform> params:Params;
@group(0) @binding(1) var tex0:texture_2d<f32>;
@group(0) @binding(2) var samp0:sampler;
@group(0) @binding(3) var tex1:texture_2d<f32>;
@group(0) @binding(4) var samp1:sampler;
struct In { @location(0) position:vec3<f32>, @location(1) uv:vec2<f32>, @location(2) uv1:vec2<f32>, @location(3) normal:vec3<f32>, @location(4) view:vec3<f32>, @location(5) color:vec4<f32> };
struct Out { @builtin(position) position:vec4<f32>, @location(0) uv:vec2<f32>, @location(1) primary:vec3<f32>, @location(2) env:vec2<f32>, @location(3) color:vec4<f32> };
fn model_light_input()->WowLightingInput {
 var i:WowLightingInput;
 // TileScene::default_scene: disabled light, no file lights, no fog; zero SH.
 i.header[2]=vec4<f32>(0.0,0.0,-1.0,0.0);i.header[5]=vec4<f32>(0.0,0.0,0.0,10000.0);
 i.model_flags=params.rows[1];i.clutter_fade=params.rows[0];i.sun_scale=params.rows[2];i.tint=params.rows[3];i.sidn=params.rows[4];i.stage1=params.rows[6];
 i.has_vertex_color=params.rows[10].y>0.5;i.anim_tint=params.rows[3].rgb;
 i.instance=params.rows[9];i.tag=63u;i.alpha_ref=params.rows[10].x;
 return i;
}
@vertex fn vs_model(v:In)->Out {
 var o:Out;o.position=vec4<f32>(v.position,1.0);o.uv=v.uv;o.color=v.color;o.env=vec2<f32>(0.0);
 if ((u32(params.rows[0].z)&4096u)!=0u || (params.rows[6].x>0.5 && params.rows[6].w<0.5)) {
   let env=wow_env_uv(v.view,wow_normalize(v.normal));
   if ((u32(params.rows[0].z)&4096u)!=0u) {o.uv=env;}
   if (params.rows[6].x>0.5 && params.rows[6].w<0.5) {o.env=env;}
 }
 if (params.rows[6].w>0.5) {o.env=v.uv1;}
 var lighting=model_light_input();lighting.vertex_color=v.color;lighting.normal=v.normal;
 o.primary=wow_vertex_primary(lighting);
 return o;
}
@fragment fn fs_model(v:Out)->@location(0) vec4<f32> {
 var uv=v.uv;
 if ((u32(params.rows[0].z)&4096u)==0u) {
   let uv_t=uv+params.rows[7].xy;let affine=params.rows[8];
   let d=(uv_t-vec2<f32>(0.5))*vec2<f32>(1.0+affine.z,1.0+affine.w);let c=1.0+affine.x;
   uv=vec2<f32>(0.5+d.x*c-d.y*affine.y,0.5+d.x*affine.y+d.y*c);
 }
 var i=model_light_input();
 var stage1_uv=v.env;
 if (params.rows[6].w>0.5) {stage1_uv=wow_uv_affine(stage1_uv+params.rows[11].xy,params.rows[12]);}
 i.tex0=textureSample(tex0,samp0,uv);i.tex1=textureSample(tex1,samp1,stage1_uv);
 i.vertex_color=v.color;i.primary=v.primary;
 return wow_model_surface(i);
}
