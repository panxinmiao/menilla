//! Myth binding for pinned benilla model surfaces. The default publication lane
//! remains fullbright; explicit source publication binds a world/view light owner.
//! Output is authored gamma in both cases, independently of scene composition.
use crate::source_light_gpu::{PlacementAlphaSlot, SourceLightBindings};
use glam::Vec4;
use myth::resources::texture::TextureSource;
use myth::resources::{
    material::{
        CanonicalMaterialBindingStamp, MaterialPublicationGate, MaterialSettings,
        SharedStorageMaterialSources,
    },
    myth_material,
    uniforms::Mat3Uniform,
    BufferRef, MaterialTrait, RenderableMaterialTrait, ResourceBuilder, ShaderDefines,
    WgslStructName,
};
use std::{any::Any, ops::Deref, sync::{Arc, OnceLock}};

/// Fullbright M2 surfaces use the source program. The client installs the
/// per-instance material-clock adapter after each model instantiation; callers
/// rendering a frozen asset can retain the authored initial values.
/// WMO/interior and lit M2 scene-light routes are diagnosed separately.
pub fn uses_source_surface(mesh: &benilla_formats::RenderSubmesh) -> bool {
    let contract =
        crate::model_material::ModelMaterialContract::from_mesh(mesh, Default::default());
    mesh.wmo_batch.is_none() && contract.fullbright()
}

/// Source surface/light functions without point bindings or stage entries.
pub const SURFACE_LIGHTING_KERNEL: &str = concat!(
    include_str!("shaders/model_surface_source.wgsl"),
    include_str!("shaders/model_lighting_source.wgsl")
);

pub const SURFACE_SHADER: &str = concat!(
    include_str!("shaders/model_surface_source.wgsl"),
    include_str!("shaders/model_lighting_source.wgsl"),
    include_str!("shaders/model_point_source.wgsl"),
    include_str!("shaders/model_surface_backend.wgsl")
);

#[myth_material(
    shader = "wow/model_surface",
    shader_template_src = SURFACE_SHADER,
    depth_shader_template_src = SURFACE_SHADER,
    crate_path = "myth::resources"
)]
pub struct WowSurfaceUniforms {
    #[uniform(default = "Vec4::ONE")]
    pub color: Vec4,
    #[uniform(default = "Vec4::ONE")]
    pub tint: Vec4,
    /// Source marker bits, stage1 enabled, stage1 preset, stage0 preset+1.
    #[uniform]
    pub modes: Vec4,
    #[uniform]
    pub uv_offset: Vec4,
    /// Source affine row: [cos-1, sin, scale.x-1, scale.y-1].
    #[uniform]
    pub uv_affine: Vec4,
    /// Stage 1 translation xy; z selects authored UV set 1 instead of reflection UVs.
    #[uniform]
    pub stage1_uv_offset: Vec4,
    #[uniform]
    pub stage1_uv_affine: Vec4,
    /// Instance body tint RGB and fade alpha, independent of coverage alpha.
    #[uniform(default = "Vec4::ONE")]
    pub instance: Vec4,
    #[uniform]
    pub highlight: Vec4,
    #[uniform]
    pub alpha_test: f32,
    #[uniform]
    pub model_flags: Vec4,
    #[uniform]
    pub sun_scale: Vec4,
    #[uniform]
    pub sidn: Vec4,
    #[uniform]
    pub clutter_fade: Vec4,
    #[uniform]
    pub source_origin: Vec4,
    /// Absolute source-render instance anchor; w=0 derives it from model TRS.
    #[uniform]
    pub source_anchor: Vec4,
    #[uniform]
    pub source_tag: u32,
    #[uniform]
    pub source_enabled: u32,
    /// Packed float index in the source frame. Zero selects the authored alpha.
    #[uniform]
    pub placement_alpha_component: u32,
    #[texture]
    pub map: TextureSlot,
    #[texture]
    pub stage1_map: TextureSlot,
}

/// Generated uniforms retain their publication gate. The world storage tail
/// uses the independent shared-storage snapshot contract; cold or inexact
/// resources retain generic recipe discovery.
#[derive(Clone, Debug, Default)]
pub struct WowSurfaceMaterial {
    base: WowSurfaceUniforms,
    lights: Option<Arc<SourceLightBindings>>,
    placement: OnceLock<PlacementAlphaSlot>,
    sort_bias: f32,
}
impl Deref for WowSurfaceMaterial {
    type Target = WowSurfaceUniforms;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl MaterialTrait for WowSurfaceMaterial {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl RenderableMaterialTrait for WowSurfaceMaterial {
    fn share_material_binding_snapshot(&self) -> bool {
        self.lights.is_some()
    }
    fn supports_extracted_rendering(&self) -> bool {
        // The uniforms and texture slots belong to the material publication.
        // Source lighting adds only read-only, owned SharedBuffer snapshots.
        true
    }
    fn supports_forward_opaque_depth(&self) -> bool {
        // Both passes use the same surface function for visibility and alpha testing.
        true
    }
    fn shader_name(&self) -> &'static str {
        self.base.shader_name()
    }
    fn shader_template(&self) -> Option<&'static str> {
        self.base.shader_template()
    }
    fn depth_shader_template(&self) -> Option<&'static str> {
        self.base.depth_shader_template()
    }
    fn publication_gate(&self) -> &MaterialPublicationGate {
        self.base.publication_gate()
    }
    fn version(&self) -> u64 {
        self.base.version()
    }
    fn shader_defines(&self) -> ShaderDefines {
        let mut defines = self.base.shader_defines();
        if self.lights.is_some() {
            defines.set("WOW_SOURCE_LIGHTING", "1");
        }
        defines
    }
    fn settings(&self) -> MaterialSettings {
        self.base.settings()
    }
    fn pipeline_overrides(&self) -> myth::resources::material::MaterialPipelineOverrides {
        myth::resources::material::MaterialPipelineOverrides {
            transparent_sort_bias: Some(self.sort_bias),
            ..self.base.pipeline_overrides()
        }
    }
    fn visit_textures(&self, visitor: &mut dyn FnMut(&TextureSource)) {
        self.base.visit_textures(visitor);
    }
    fn define_bindings<'a>(&'a self, builder: &mut ResourceBuilder<'a>) {
        self.base.define_bindings(builder);
        if let Some(lights) = &self.lights {
            let frame = lights.frame.snapshot();
            let probes = lights.probes.snapshot();
            for (name, snapshot) in [("source_frame", &frame), ("source_probes", &probes)] {
                builder.add_shared_storage_buffer(
                    name,
                    snapshot,
                    true,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    Some(WgslStructName::Name("vec4<f32>".into())),
                );
            }
        }
    }
    fn uniform_buffer(&self) -> BufferRef {
        self.base.uniform_buffer()
    }
    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        self.base.with_uniform_bytes(f);
    }
    fn canonical_binding_stamp(&self) -> Option<CanonicalMaterialBindingStamp> {
        if self.lights.is_some() {
            return None;
        }
        self.base.canonical_binding_stamp()
    }
    fn shared_storage_sources(&self) -> Option<SharedStorageMaterialSources<'_>> {
        let lights = self.lights.as_ref()?;
        Some(SharedStorageMaterialSources::new(
            self.base.canonical_binding_stamp()?,
            [&lights.frame, &lights.probes],
        ))
    }
}

impl WowSurfaceMaterial {
    /// Bind before publishing the material asset. Clones keep this world owner
    /// but own a fresh material gate; preview/world domains must not share it.
    pub fn with_source_lighting(mut self, lights: Arc<SourceLightBindings>) -> Self {
        if self.placement.get().is_some_and(|slot| !slot.belongs_to(&lights.placement_alphas)) {
            self.placement.take();
            self.base.set_placement_alpha_component(0);
        }
        self.lights = Some(lights);
        self.set_source_enabled(true);
        self
    }
    /// Availability switch only; it does not select a framebuffer colour domain.
    /// Unavailable source models discard instead of inventing neutral lighting.
    pub fn set_source_enabled(&self, enabled: bool) {
        self.base.set_source_enabled(u32::from(enabled));
    }
    pub fn source_lighting_bindings(&self) -> Option<&Arc<SourceLightBindings>> {
        self.lights.as_ref()
    }

    pub fn has_placement_alpha(&self) -> bool {
        self.placement.get().is_some()
    }

    pub fn uses_placement_alpha(&self, slot: &PlacementAlphaSlot) -> bool {
        self.placement.get().is_some_and(|bound| bound.same_slot(slot))
    }

    /// Bind once when adopting a private rigid-placement material. The uniform
    /// index and the CPU lease are installed in the same material publication.
    pub fn bind_placement_alpha(&self, slot: &PlacementAlphaSlot) -> bool {
        if self.has_placement_alpha() {
            return self.uses_placement_alpha(slot);
        }
        if !self.lights.as_ref().is_some_and(|l| slot.belongs_to(&l.placement_alphas)) {
            return false;
        }
        let mut uniforms = self.base.uniforms_mut();
        let bound = self.placement.get_or_init(|| slot.clone());
        uniforms.placement_alpha_component = bound.component();
        bound.same_slot(slot)
    }

    pub fn placement_alpha(&self) -> f32 {
        self.placement.get().map_or(1., PlacementAlphaSlot::value)
    }

    /// World binding and component used by the shader. Readers can capture the
    /// same immutable frame once for all materials in this publication domain.
    pub fn placement_alpha_binding(&self) -> Option<(Arc<SourceLightBindings>, u32)> {
        let component = self.placement.get()?.component();
        Some((self.lights.clone()?, component))
    }

    /// Current simulation value for source behavior (including an update
    /// which hasn't reached the world publication yet).
    pub fn effective_instance(&self) -> Vec4 {
        let mut value = self.instance();
        value.w *= self.placement_alpha();
        value
    }
    pub fn from_contract(contract: &crate::model_material::ModelMaterialContract) -> Self {
        let material = Self {
            sort_bias: contract.transparent_sort_bias,
            ..Default::default()
        };
        let source = &contract.uniforms;
        material.set_modes(Vec4::new(
            source.clutter_fade[2],
            source.stage1[0],
            source.stage1[1],
            source.stage1[2],
        ));
        material.set_tint(Vec4::from_array(source.tint));
        material.set_model_flags(Vec4::from_array(source.model_flags));
        material.set_sun_scale(Vec4::from_array(source.sun_scale));
        material.set_sidn(Vec4::from_array(source.sidn));
        material.set_clutter_fade(Vec4::from_array(source.clutter_fade));
        material.set_uv_offset(Vec4::new(source.sun_scale[2], source.sun_scale[3], 0., 0.));
        material.set_stage1_uv_offset(Vec4::new(
            source.stage1_uv[2],
            source.stage1_uv[3],
            source.stage1[3],
            0.,
        ));
        material.set_alpha_test(contract.alpha_reference.unwrap_or(0.));
        *material.settings_mut() = myth::resources::material::MaterialSettings {
            alpha_mode: match contract.alpha_lane {
                crate::model_material::AlphaLane::Opaque => myth::resources::AlphaMode::Opaque,
                crate::model_material::AlphaLane::Mask => myth::resources::AlphaMode::Mask,
                crate::model_material::AlphaLane::Blend => myth::resources::AlphaMode::Blend,
            },
            blend_state: contract.blend.gpu_state(),
            alpha_to_coverage: false,
            depth_write: contract.depth_write,
            depth_test: contract.depth_test,
            side: if contract.two_sided {
                myth::resources::Side::Double
            } else {
                myth::resources::Side::Front
            },
        };
        material
    }
}
