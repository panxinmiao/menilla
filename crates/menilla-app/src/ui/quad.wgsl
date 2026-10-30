// Myth binding adapter of upstream src/shaders/ui_quad.wgsl. Source combine,
// masks, alpha tests and premultiplication run in gamma bytes before final decode.
// SPDX-License-Identifier: MIT OR Apache-2.0
@group(0) @binding(0) var image:texture_2d<f32>;
@group(0) @binding(1) var image_sampler:sampler;
@group(1) @binding(0) var mask_image:texture_2d<f32>;
@group(1) @binding(1) var mask_sampler:sampler;
struct In {
 @location(0) position:vec2<f32>, @location(1) uv:vec2<f32>, @location(2) color:vec4<f32>,
 @location(3) local:vec2<f32>, @location(4) flags:vec2<f32>, @location(5) uv_clamp:vec4<f32>, @location(6) blend:f32,
};
struct Out {
 @builtin(position) position:vec4<f32>, @location(0) uv:vec2<f32>, @location(1) color:vec4<f32>,
 @location(2) local:vec2<f32>, @location(3) flags:vec2<f32>, @location(4) uv_clamp:vec4<f32>, @location(5) blend:f32,
};
@vertex fn vs_quad(i:In)->Out {
 var o:Out;o.position=vec4<f32>(i.position,0.0,1.0);o.uv=i.uv;o.color=i.color;
 o.local=i.local;o.flags=i.flags;o.uv_clamp=i.uv_clamp;o.blend=i.blend;return o;
}
fn map_srgb_to_linear(c:vec3<f32>)->vec3<f32>{return select(pow((c+0.055)/1.055,vec3<f32>(2.4)),c/12.92,c<=vec3<f32>(0.04045));}
fn map_linear_to_srgb(c:vec3<f32>)->vec3<f32>{return select(1.055*pow(max(c,vec3<f32>(0.0)),vec3<f32>(1.0/2.4))-0.055,c*12.92,c<=vec3<f32>(0.0031308));}
fn sample_quad(i:Out)->vec4<f32>{
 let lo=min(i.uv_clamp.xy,i.uv_clamp.zw);let hi=max(i.uv_clamp.xy,i.uv_clamp.zw);
 let uv=select(i.uv,clamp(i.uv,lo,hi),i.uv_clamp.xy<=i.uv_clamp.zw);
 let t=textureSample(image,image_sampler,uv);
 var texel=t.rgb;
 if i.flags.y>1.5 && i.flags.y<2.5 {texel=map_linear_to_srgb(texel);}
 var rgb=texel*i.color.rgb;
 if i.flags.y>0.5 && i.flags.y<1.5 {rgb=vec3<f32>(dot(texel,vec3<f32>(0.299,0.587,0.114)));}
 var m=1.0;
 if i.flags.x>1.5 {
   let inside=f32(all(i.local>=vec2<f32>(0.0))&&all(i.local<=vec2<f32>(1.0)));
   let ms=textureSampleLevel(mask_image,mask_sampler,clamp(i.local,vec2<f32>(0.0),vec2<f32>(1.0)),0.0);
   m*=ms.a*inside;rgb*=ms.rgb;
 } else if i.flags.x>0.5 {m*=1.0-smoothstep(0.48,0.5,distance(i.uv,vec2<f32>(0.5)));}
 let k=i.color.a*m;
 switch u32(i.blend) {
  case 0u:{return vec4<f32>(rgb*m,m);}
  case 1u:{if t.a<223.5/255.0 {discard;}return vec4<f32>(rgb*m,m);}
  case 4u:{if t.a*i.color.a<0.5/255.0 {discard;}return vec4<f32>(mix(vec3<f32>(1.0),rgb,m),1.0);}
  default:{}
 }
 let a=t.a*k;let weight=select(a,k,i.flags.y>2.5);
 if i.blend==3.0 {return vec4<f32>(rgb*weight,0.0);}
 return vec4<f32>(rgb*weight,a);
}
@fragment fn fs_quad(i:Out)->@location(0) vec4<f32>{return sample_quad(i);}
@fragment fn fs_key(i:Out)->@location(0) vec4<f32>{return sample_quad(i);}
@fragment fn fs_premultiplied(i:Out)->@location(0) vec4<f32>{return sample_quad(i);}
@fragment fn fs_minimap_tile(i:Out)->@location(0) vec4<f32>{
 let c=textureSample(image,image_sampler,i.uv);
 if c.a<bitcast<f32>(0x3f60e0e2u){discard;}
 return vec4<f32>(map_srgb_to_linear(c.rgb)*i.color.rgb,1.0);
}
