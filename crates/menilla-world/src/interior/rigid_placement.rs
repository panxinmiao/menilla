use super::*;
use menilla_assets::static_gx::Shade;
use myth::resources::AlphaMode;

impl WorldRooms {
    /// Adopt a complete ADT placement only while its ordinary runtime leaves
    /// still match the rigid source publication. A declined model continues
    /// into the ordinary room binding with its instance untouched.
    pub(super) fn rigid_placement_parts(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        root: NodeHandle,
        model: &PublishedModel,
        instance: &ModelInstanceParts,
    ) -> Option<Vec<outdoor_regions::OutdoorPart>> {
        if !instance.matches(scene, root, model) || instance.is_logical() {
            return None;
        }
        let path = benilla_formats::m2_file_name(&model.path)?.to_ascii_lowercase();
        if !self.m2.get(&path)?.lights.is_empty() {
            return None;
        }
        let templates = model.native_cell_mesh_templates(assets)?;
        let (constant_materials, parts) =
            model_parts(scene, assets, root, model, Some(instance));
        if !constant_materials
            || parts.is_empty()
            || parts.len() != templates.len()
            || parts.len() != instance.batches().len()
        {
            return None;
        }
        let mut leaves = Vec::with_capacity(parts.len());
        for (part, (batch, template)) in parts.into_iter().zip(&templates) {
            let mesh = scene.mesh(part.node)?;
            let constant = part.constant?;
            let bound = part.bound?;
            if part.batch != *batch
                || mesh.geometry != template.geometry
                || mesh.material == template.material
                || mesh.render_order != 0
                || mesh.morph_generation() != 0
                || !mesh.visible
                || !constant.visible
                || constant.alpha != 1.
                || !bound.center.is_finite()
                || !bound.half_extents.is_finite()
            {
                return None;
            }
            let source_material = assets.materials.get(template.material)?;
            let source = source_material.as_custom::<WowSurfaceMaterial>()?;
            let private_material = assets.materials.get(mesh.material)?;
            let private = private_material.as_custom::<WowSurfaceMaterial>()?;
            if !Arc::ptr_eq(
                source.source_lighting_bindings()?,
                private.source_lighting_bindings()?,
            ) {
                return None;
            }
            let selector = private.uniforms().sun_scale.x;
            let shade = if selector == ShadeSelector::Lit.value() {
                Shade::Lit
            } else if selector == ShadeSelector::Matte.value() {
                Shade::Matte
            } else if selector == ShadeSelector::Shaded.value() {
                Shade::Shaded
            } else {
                return None;
            };
            let source = &part.source;
            let form = model.source_form_admission(part.batch)?;
            let settings = private.settings();
            if !form.admits(source, shade, false)
                || source.welded_billboard
                || source.uv_seq.is_some()
                || source.uv_rot_seq.is_some()
                || source.uv_scale_seq.is_some()
                || source.rgb_seq.is_some()
                || source.wmo_batch.is_some()
                || source.wmo_group.is_some()
                || private.stage1_map().is_some()
                || private.uniforms().instance.w != 1.
                || !settings.depth_test
                || !settings.depth_write
                || !matches!(settings.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
                || settings
                    .blend_state
                    .is_some_and(|blend| blend != myth::wgpu::BlendState::REPLACE)
            {
                return None;
            }
            leaves.push(outdoor_regions::OutdoorPart {
                node: part.node,
                bound,
                material: mesh.material,
                source: part.source,
                constant,
            });
        }
        Some(leaves)
    }
}
