//! Source-owned static geometry in the ordinary native depth/color pipeline.
//! This is a real Mesh/Material, never an opaque-replacement or custom pass.
use super::{
    FormAdmission, ItemState, Region, Shade, WORD_MATTE, WORD_SHADE_LIT, WORD_UNLIT, WORD_WMO,
};
use crate::{model_material::ShadeSelector, surface_material::WowSurfaceMaterial, PublishedModel};
use anyhow::{ensure, Result};
use glam::Vec3;
use myth::{
    assets::AssetServer,
    resources::{
        material::{
            MaterialPipelineOverrides, MaterialPublicationGate, MaterialSettings,
            SharedStorageMaterialSources,
        },
        texture::TextureSource,
        AlphaMode, Attribute, BufferRef, Geometry, GeometryHandle, Material, MaterialHandle,
        MaterialTrait, Mesh, RenderableMaterialTrait, ResourceBuilder, ShaderDefines, SharedBuffer,
        Side, WgslStructName,
    },
};
use parking_lot::Mutex;
use std::{
    any::Any,
    sync::{Arc, Weak},
};

const SHADER: &str = concat!(
    include_str!("../shaders/model_surface_source.wgsl"),
    include_str!("../shaders/model_lighting_source.wgsl"),
    include_str!("../shaders/model_point_source.wgsl"),
    include_str!("../shaders/native_static_cell_backend.wgsl"),
);

/// Cold canonical content key, scoped by the existing World/scene owner.
/// This is a map key for a real cell, not a second material cache.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NativeCellMaterialKey {
    texture: Option<myth::resources::TextureHandle>,
    uniforms: Vec<u8>,
    policy: String,
    light_ids: [u64; 2],
}
pub fn native_cell_material_key(
    mesh: &benilla_formats::RenderSubmesh,
    form: FormAdmission,
    texture: Option<myth::resources::TextureHandle>,
    shade: Shade,
    source: &WowSurfaceMaterial,
) -> Option<NativeCellMaterialKey> {
    if source.has_placement_alpha()
        || !form.admits(mesh, shade, false)
        || mesh.welded_billboard
        || mesh.uv_seq.is_some()
        || mesh.uv_rot_seq.is_some()
        || mesh.uv_scale_seq.is_some()
        || mesh.rgb_seq.is_some()
        || mesh.normals.len() != mesh.positions.len()
        || mesh.uvs.len() != mesh.positions.len()
        || mesh.positions.is_empty()
        || mesh.indices.is_empty()
        || mesh.wmo_batch.is_some()
        || mesh.wmo_group.is_some()
        || source.map() != texture
        || source.stage1_map().is_some()
    {
        return None;
    }
    // Complete physical source snapshot, without cloning geometry or sampling
    // the animation clock. Caller supplies its canonical private source clone.
    let _publication = source.publication_gate().try_read()?;
    let settings = source.settings();
    if !settings.depth_write
        || !settings.depth_test
        || !matches!(settings.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
        || !matches!(settings.side, Side::Front | Side::Double)
        || settings.alpha_to_coverage
        || settings
            .blend_state
            .is_some_and(|blend| blend != wgpu::BlendState::REPLACE)
        || source
            .pipeline_overrides()
            .transparent_sort_bias
            .is_some_and(|bias| bias != 0.)
    {
        return None;
    }
    let selector = match shade {
        Shade::Lit => ShadeSelector::Lit,
        Shade::Matte => ShadeSelector::Matte,
        Shade::Shaded => ShadeSelector::Shaded,
        Shade::Rig => return None,
    };
    {
        let u = source.uniforms();
        if u.sun_scale.x != selector.value()
            || u.model_flags.x > 0.5
            || u.instance.w != 1.
            || u.source_enabled == 0
        {
            return None;
        }
    }
    let mut uniforms = Vec::new();
    source.with_uniform_bytes(&mut |bytes| uniforms.extend_from_slice(bytes));
    let light = source.source_lighting_bindings()?;
    let light_ids = [
        light.frame.snapshot().buffer().id,
        light.probes.snapshot().buffer().id,
    ];
    let policy = format!(
        "{:?}|{:?}|{:?}",
        settings,
        source.shader_defines(),
        source.pipeline_overrides()
    );
    Some(NativeCellMaterialKey {
        texture,
        uniforms,
        policy,
        light_ids,
    })
}

/// One ordinary material owns the exact source template and native shared
/// buffers. Record generations use generic material planning, with no new cache.
#[derive(Clone, Debug)]
pub struct NativeStaticCellMaterial {
    source: WowSurfaceMaterial,
    records: Arc<SharedBuffer>,
}
impl MaterialTrait for NativeStaticCellMaterial {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl RenderableMaterialTrait for NativeStaticCellMaterial {
    fn supports_extracted_rendering(&self) -> bool {
        // The source publication owns the primary uniform, textures and
        // lighting. The additional cell rows are immutable storage snapshots.
        self.source.supports_extracted_rendering()
    }

    fn shader_name(&self) -> &'static str {
        "wow/native_static_cell"
    }
    fn shader_template(&self) -> Option<&'static str> {
        Some(SHADER)
    }
    fn depth_shader_template(&self) -> Option<&'static str> {
        Some(SHADER)
    }
    fn supports_forward_opaque_depth(&self) -> bool {
        true
    }
    fn publication_gate(&self) -> &MaterialPublicationGate {
        self.source.publication_gate()
    }
    fn version(&self) -> u64 {
        self.source.version()
    }
    fn shader_defines(&self) -> ShaderDefines {
        self.source.shader_defines()
    }
    fn settings(&self) -> MaterialSettings {
        self.source.settings()
    }
    fn pipeline_overrides(&self) -> MaterialPipelineOverrides {
        self.source.pipeline_overrides()
    }
    fn visit_textures(&self, visit: &mut dyn FnMut(&TextureSource)) {
        self.source.visit_textures(visit);
    }
    fn define_bindings<'a>(&'a self, builder: &mut ResourceBuilder<'a>) {
        self.source.define_bindings(builder);
        let snapshot = self.records.snapshot();
        builder.add_shared_storage_buffer(
            "cell_items",
            &snapshot,
            true,
            wgpu::ShaderStages::VERTEX_FRAGMENT,
            Some(WgslStructName::Name("vec4<u32>".into())),
        );
    }
    fn uniform_buffer(&self) -> BufferRef {
        self.source.uniform_buffer()
    }
    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        self.source.with_uniform_bytes(f);
    }
    fn shared_storage_sources(&self) -> Option<SharedStorageMaterialSources<'_>> {
        let mut sources = self.source.shared_storage_sources()?;
        sources.storage.push(&self.records);
        Some(sources)
    }
    fn share_material_binding_snapshot(&self) -> bool {
        true
    }
}

/// Resource owner retained by the existing world cell. Cloned source
/// publications keep texture/template leases alive through unload/rebake.
pub struct PublishedNativeCell {
    assets: AssetServer,
    geometry: GeometryHandle,
    material: MaterialHandle,
    region: Arc<Region>,
    state: Arc<NativeCellState>,
    _sources: Vec<PublishedModel>,
}
#[derive(Debug)]
struct NativeCellState {
    records: Arc<SharedBuffer>,
    pending: Mutex<Vec<[u32; 4]>>,
}
/// Non-owning membership in one exact cell allocation, not a node registry.
#[derive(Clone)]
pub struct NativeCellMember {
    cell: Weak<PublishedNativeCell>,
    index: usize,
}
impl NativeCellMember {
    pub fn is_alive(&self) -> bool {
        self.cell.strong_count() > 0
    }
    pub fn set(&self, state: ItemState) -> Result<bool> {
        ensure!(state.probe_slot < 8192, "cell probe slot");
        let owner = self
            .cell
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("native cell retired"))?;
        let mut pending = owner.state.pending.lock();
        let row = pending
            .get_mut(self.index)
            .ok_or_else(|| anyhow::anyhow!("cell member out of range"))?;
        let next = [0, 0, 0, state.record_flags()];
        let changed = *row != next;
        *row = next;
        Ok(changed)
    }
    pub fn kill(&self) -> Result<bool> {
        let owner = self
            .cell
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("native cell retired"))?;
        let mut pending = owner.state.pending.lock();
        let row = pending
            .get_mut(self.index)
            .ok_or_else(|| anyhow::anyhow!("cell member out of range"))?;
        let changed = row[3] & 1 == 0;
        row[3] |= 1;
        Ok(changed)
    }
    pub fn same_cell(&self, other: &Self) -> bool {
        self.cell.ptr_eq(&other.cell)
    }
}
impl PublishedNativeCell {
    /// Input must already be grouped by one exact source texture/pipeline.
    /// Initial scope is source M2 only, opaque/masked, supported source light.
    pub fn publish(
        assets: &AssetServer,
        region: Arc<Region>,
        source: WowSurfaceMaterial,
        owners: Vec<PublishedModel>,
        states: &[ItemState],
    ) -> Result<Self> {
        ensure!(
            !region.draws.is_empty() && region.draws.len() == states.len(),
            "cell item/state shape"
        );
        ensure!(
            !owners.is_empty(),
            "cell source publications must own resource leases"
        );
        ensure!(
            source.source_lighting_bindings().is_some(),
            "cell needs actual source lights"
        );
        ensure!(source.stage1_map().is_none(), "cell excludes stage 1");
        ensure!(!source.has_placement_alpha(), "cell needs a static source alpha");
        let settings = source.settings();
        ensure!(
            matches!(settings.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
                && settings.depth_write
                && settings.depth_test
                && matches!(settings.side, Side::Front | Side::Double)
                && settings
                    .blend_state
                    .is_none_or(|blend| blend == wgpu::BlendState::REPLACE)
                && !settings.alpha_to_coverage,
            "cell source depth/alpha policy"
        );
        let (is_m2, family) = {
            let u = source.uniforms();
            (u.model_flags.x <= 0.5, u.sun_scale.x)
        };
        ensure!(is_m2, "initial native cells exclude WMO geometry");
        let family_word = if family == ShadeSelector::Matte.value() {
            WORD_MATTE
        } else if family == ShadeSelector::Lit.value() {
            WORD_SHADE_LIT
        } else {
            ensure!(
                family == ShadeSelector::Shaded.value(),
                "cell excludes Rig/unknown shade"
            );
            0
        };
        let unlit = {
            let u = source.uniforms();
            u.model_flags.w > 0.5
        };
        ensure!(
            region.vertices.iter().all(|v| (v.word & WORD_WMO) == 0
                && (v.word & (WORD_MATTE | WORD_SHADE_LIT)) == family_word
                && ((v.word & WORD_UNLIT) != 0) == unlit),
            "cell source family mismatch"
        );
        let texture = source.map();
        ensure!(
            region.draws.iter().all(|draw| draw.texture == texture
                && draw.cutout == (settings.alpha_mode == AlphaMode::Mask)
                && draw.two_sided == (settings.side == Side::Double)),
            "cell must contain one texture/pipeline"
        );
        ensure!(
            region.origin.is_finite()
                && region.indices.len() % 3 == 0
                && region
                    .indices
                    .iter()
                    .all(|&i| (i as usize) < region.vertices.len()),
            "cell index range/origin"
        );
        let mut end = 0usize;
        for (item, draw) in region.draws.iter().enumerate() {
            ensure!(
                draw.index_range.start as usize == end
                    && draw.index_range.end >= draw.index_range.start
                    && draw.index_range.end as usize <= region.indices.len()
                    && (draw.index_range.end - draw.index_range.start) % 3 == 0,
                "cell draw partition"
            );
            ensure!(
                region.indices[draw.index_range.start as usize..draw.index_range.end as usize]
                    .iter()
                    .all(|&index| (region.vertices[index as usize].word & 65535) == item as u32),
                "cell triangles must retain one item"
            );
            end = draw.index_range.end as usize;
        }
        ensure!(end == region.indices.len(), "cell draw partition tail");
        ensure!(
            region.vertices.iter().all(|v| v
                .position
                .iter()
                .chain(&v.normal)
                .chain(&v.uv)
                .chain(&v.anchor)
                .chain(&v.color)
                .all(|value| value.is_finite())),
            "cell nonfinite stream"
        );
        let mut geometry = Geometry::new();
        let positions: Vec<_> = region.vertices.iter().map(|v| v.position).collect();
        let normals: Vec<_> = region.vertices.iter().map(|v| v.normal).collect();
        let uvs: Vec<_> = region.vertices.iter().map(|v| v.uv).collect();
        let words: Vec<_> = region.vertices.iter().map(|v| v.word).collect();
        let anchors: Vec<_> = region.vertices.iter().map(|v| v.anchor).collect();
        let colors: Vec<_> = region.vertices.iter().map(|v| v.color).collect();
        for (name, attribute) in [
            (
                "position",
                Attribute::new_planar(&positions, wgpu::VertexFormat::Float32x3),
            ),
            (
                "normal",
                Attribute::new_planar(&normals, wgpu::VertexFormat::Float32x3),
            ),
            (
                "uv",
                Attribute::new_planar(&uvs, wgpu::VertexFormat::Float32x2),
            ),
            (
                "gx_word",
                Attribute::new_planar(&words, wgpu::VertexFormat::Uint32),
            ),
            (
                "gx_anchor",
                Attribute::new_planar(&anchors, wgpu::VertexFormat::Float32x3),
            ),
            (
                "color",
                Attribute::new_planar(&colors, wgpu::VertexFormat::Float32x4),
            ),
        ] {
            geometry.set_attribute(name, attribute);
        }
        geometry.set_indices_u32(&region.indices);
        geometry.compute_bounding_volume();
        crate::model::interleave_publication_attributes(&mut geometry)?;
        let pending = records(states)?;
        let records = Arc::new(SharedBuffer::new(
            Arc::new(pending.clone()),
            Some("native static cell items"),
        ));
        let material = assets
            .materials
            .add(Material::new_custom(NativeStaticCellMaterial {
                source,
                records: records.clone(),
            }));
        let geometry = assets.geometries.add(geometry);
        let state = Arc::new(NativeCellState {
            records,
            pending: Mutex::new(pending),
        });
        Ok(Self {
            assets: assets.clone(),
            geometry,
            material,
            region,
            state,
            _sources: owners,
        })
    }
    pub fn mesh(&self) -> Mesh {
        Mesh::new(self.geometry, self.material)
    }
    /// Absolute source-render origin. The host subtracts its existing scene origin.
    pub fn origin(&self) -> Vec3 {
        self.region.origin
    }
    pub fn region(&self) -> &Arc<Region> {
        &self.region
    }
    /// Publish before native material preparation. No geometry rebake or new
    /// generation on unchanged bytes; old frame snapshots stay immutable.
    pub fn member(self: &Arc<Self>, index: usize) -> Option<NativeCellMember> {
        (index < self.region.draws.len()).then(|| NativeCellMember {
            cell: Arc::downgrade(self),
            index,
        })
    }
    pub fn update_states(&self, states: &[ItemState]) -> Result<bool> {
        ensure!(
            states.len() == self.region.draws.len(),
            "cell state membership changed"
        );
        *self.state.pending.lock() = records(states)?;
        Ok(self.flush_states())
    }
    /// One commit after all members wrote their existing gates. CPU pending
    /// POD data is owned by this resource, not a second membership lookup.
    pub fn flush_states(&self) -> bool {
        let next = self.state.pending.lock();
        if self.state.records.snapshot().bytes()
            == bytemuck::cast_slice::<[u32; 4], u8>(next.as_slice())
        {
            return false;
        }
        self.state.records.publish(Arc::new(next.clone()));
        true
    }
}
impl Drop for PublishedNativeCell {
    fn drop(&mut self) {
        self.assets.materials.remove(self.material);
        self.assets.geometries.remove(self.geometry);
    }
}
fn records(states: &[ItemState]) -> Result<Vec<[u32; 4]>> {
    ensure!(
        states.iter().all(|state| state.probe_slot < 8192),
        "cell probe slot"
    );
    Ok(states
        .iter()
        .map(|state| [0, 0, 0, state.record_flags()])
        .collect())
}
