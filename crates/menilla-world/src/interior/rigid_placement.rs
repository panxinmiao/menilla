use super::*;
use menilla_assets::static_gx::Shade;
use myth::resources::AlphaMode;

impl WorldRooms {
    /// Adopt a complete ADT placement only while its ordinary runtime leaves
    /// still match the rigid source publication. A declined model continues
    /// into the ordinary room binding with its instance untouched.
    pub(crate) fn rigid_placement_parts(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        model: &PublishedModel,
        instance: &ModelInstanceParts,
        scale: f32,
    ) -> Option<(Vec<(NodeHandle, Aabb)>, Vec<MaterialHandle>)> {
        if !scale.is_finite()
            || scale <= 0.
            || !instance.matches(scene, root, model)
            || instance.is_logical()
            || model.authored_bounds.is_none()
        {
            return None;
        }
        let (radius, _) = source_world_lights::m2_fade(&model.authored_bounds, scale);
        let path = benilla_formats::m2_file_name(&model.path)?.to_ascii_lowercase();
        if !radius.is_finite() || radius <= 7. || !self.m2.get(&path)?.lights.is_empty() {
            return None;
        }
        let templates = model.native_cell_mesh_templates(assets)?;
        let (constant_materials, mut parts) =
            model_parts(scene, assets, root, model, Some(instance));
        if !constant_materials
            || parts.is_empty()
            || parts.len() != templates.len()
            || parts.len() != instance.batches().len()
        {
            return None;
        }
        let mut leaves = Vec::with_capacity(parts.len());
        let mut materials = Vec::with_capacity(parts.len());
        for (part, (batch, template)) in parts.iter().zip(&templates) {
            let mesh = scene.mesh(part.node)?;
            let constant = part.constant.as_ref()?;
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
            leaves.push((part.node, bound));
            materials.push(mesh.material);
        }

        // Use the same contract and private materials as publish_models. The
        // region owner advances the placement's ordinary ground-shade ramp.
        let gate = PartGate {
            placed: true,
            interior: Some(false),
            shade: Some(ShadeSelector::Lit.value()),
            shade_byte: GroundShade::default().byte(),
            ..PartGate::default()
        };
        for part in &mut parts {
            publish_part(
                scene,
                assets,
                part.node,
                part.material,
                &part.source,
                part.constant.as_mut(),
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            );
        }
        Some((leaves, materials))
    }
}
