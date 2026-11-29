// WoW effect blend semantics retained from pinned benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
struct View {
    view_projection: mat4x4<f32>,
    viewport: vec4<f32>,
    view_from_world: mat4x4<f32>,
    light: array<vec4<f32>,21>,
};
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage,read> draw_rows:array<vec4<f32>>;
@group(1) @binding(0) var effect_texture: texture_2d<f32>;
@group(1) @binding(1) var effect_sampler: sampler;
@group(1) @binding(2) var stage1_texture:texture_2d<f32>;
@group(1) @binding(3) var stage1_sampler:sampler;

struct Vertex {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};
struct Fragment {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) primary:vec3<f32>,
    @location(4) @interpolate(flat) draw:u32,
    @location(5) eye_depth:f32,
    @location(6) env_uv:vec2<f32>,
};
// Geometry particles and ChildDraw models use the same per-vertex primary as
// ordinary models; the point term retains its bound count from the host.
fn child_light_input(draw:u32, color:vec4<f32>)->WowLightingInput {
    let base=draw*16u;
    var i:WowLightingInput;
    i.header=view.light;
    i.clutter_fade=draw_rows[base]; i.model_flags=draw_rows[base+1u];
    i.sun_scale=draw_rows[base+2u]; i.tint=draw_rows[base+3u];
    i.sidn=draw_rows[base+4u]; i.stage1=draw_rows[base+6u];
    i.vertex_color=color; i.anim_tint=draw_rows[base+7u].xyz;
    i.instance=vec4<f32>(1.0,1.0,1.0,round(clamp(draw_rows[base+7u].w,0.0,1.0)*63.0)/63.0);
    i.tag=u32(round(i.instance.w*63.0));
    if draw_rows[base+8u].w>0.5 { i.tag |= 0x40000000u; }
    for(var p=0u;p<7u;p++){ i.probe[p]=draw_rows[base+9u+p]; }
    i.has_vertex_color=true; i.alpha_ref=draw_rows[base+8u].y;
    return i;
}
@vertex fn vs_effect(v: Vertex, @builtin(instance_index) draw:u32) -> Fragment {
    return effect_vertex(v, draw, vec3<f32>(0.0), vec4<f32>(0.0));
}
@vertex fn vs_lit_effect(v: Vertex, @builtin(instance_index) draw:u32,
                         @location(3) normal:vec3<f32>, @location(4) point:vec4<f32>) -> Fragment {
    return effect_vertex(v, draw, normal, point);
}
fn effect_vertex(v: Vertex, draw:u32, normal:vec3<f32>, point:vec4<f32>) -> Fragment {
    var out: Fragment;
    out.position = view.view_projection * vec4<f32>(v.position, 1.0);
    out.uv = v.uv;
    out.color = v.color;
    out.draw=draw; out.primary=vec3<f32>(0.0);
    let p_view=(view.view_from_world*vec4<f32>(v.position,1.0)).xyz;
    out.eye_depth=-p_view.z;
    let base=draw*16u;
    if draw_rows[base+8u].x>1.5 {
        var lighting=child_light_input(draw,v.color);
        lighting.normal=normal; lighting.point_lit=point;
        out.primary=wow_vertex_primary(lighting);
    }
    // Source celestial sprites sit at the fixed reverse-Z far plane.
    if draw_rows[base+8u].x<1.5 && draw_rows[base+8u].w>0.5 { out.position.z=0.0; }
    out.env_uv=vec2<f32>(0.0);
    if draw_rows[base+8u].x>1.5 && ((u32(draw_rows[base].z)&4096u)!=0u || draw_rows[base+6u].x>0.5) {
        let n_view=normalize((view.view_from_world*vec4<f32>(normal,0.0)).xyz);
        out.env_uv=wow_env_uv(p_view,n_view);
        if (u32(draw_rows[base].z)&4096u)!=0u { out.uv=out.env_uv; }
    }
    return out;
}
fn authored(in: Fragment) -> vec4<f32> {
    let base=in.draw*16u;
    let mode=draw_rows[base+8u];
    let tex=textureSample(effect_texture,effect_sampler,in.uv);
    let second=textureSample(stage1_texture,stage1_sampler,in.env_uv);
    // This lane binds the atlas's sRGB view: hardware decodes before filtering.
    // The source glare material applies its linear tint, encodes, then premultiplies.
    if mode.x<1.5 && mode.w>0.5 {
        let tint=draw_rows[base+7u];
        let linear=tex.rgb*tint.rgb;
        let gamma=select(12.92*linear,1.055*pow(max(linear,vec3<f32>(0.0)),vec3<f32>(1.0/2.4))-0.055,linear>vec3<f32>(0.0031308));
        return vec4<f32>(gamma*(tex.a*tint.a),0.0);
    }
    if view.light[5].w>0.0 && in.eye_depth>view.light[5].w { discard; }
    if mode.x>1.5 {
        var i=child_light_input(in.draw,in.color);
        i.tex0=tex; i.tex1=vec4<f32>(1.0);
        if i.stage1.x>0.5 { i.tex1=second; }
        i.primary=in.primary; i.eye_depth=in.eye_depth;
        return wow_model_surface(i);
    }
    var c=tex*in.color;
    if mode.x>0.5 {
        let L=-normalize(view.light[2].xyz);
        let lit=clamp(view.light[0].rgb+view.light[1].rgb*max(dot(vec3<f32>(0.0,1.0,0.0),L),0.0),vec3<f32>(0.0),vec3<f32>(1.0));
        c=vec4<f32>(c.rgb*lit,c.a);
    }
    let fog_override=draw_rows[base+15u];
    if (view.light[4].w>0.5 || fog_override.z>0.5) && mode.z>0.5 {
        var span=view.light[5].xy;
        if fog_override.z>0.5 { span=fog_override.xy; }
        let factor=clamp((span.y-in.eye_depth)/max(span.y-span.x,0.001),0.0,1.0);
        var fog=view.light[4].rgb;
        if mode.z>1.5 && mode.z<2.5 { fog=vec3<f32>(0.0); }
        else if mode.z>2.5 && mode.z<3.5 { fog=vec3<f32>(1.0); }
        else if mode.z>3.5 { fog=vec3<f32>(0.50196078); }
        c=vec4<f32>(mix(fog,c.rgb,factor),c.a);
    }
    return c;
}
@fragment fn fs_effect(in: Fragment) -> @location(0) vec4<f32> {
    return authored(in);
}
@fragment fn fs_opaque(in: Fragment) -> @location(0) vec4<f32> {
    return vec4<f32>(authored(in).rgb, 1.0);
}
@fragment fn fs_alpha_key(in: Fragment) -> @location(0) vec4<f32> {
    let c = authored(in);
    if draw_rows[in.draw*16u+8u].x<1.5 && c.a < 224.0 / 255.0 { discard; }
    return vec4<f32>(c.rgb, 1.0);
}
@fragment fn fs_multiply(in: Fragment) -> @location(0) vec4<f32> {
    let c = authored(in);
    if draw_rows[in.draw*16u+8u].x>1.5 { return c; }
    return vec4<f32>(c.rgb * c.a, c.a);
}
@fragment fn fs_mod2x(in: Fragment) -> @location(0) vec4<f32> {
    return vec4<f32>(authored(in).rgb, 1.0);
}
