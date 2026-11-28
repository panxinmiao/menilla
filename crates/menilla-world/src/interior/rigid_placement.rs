use super::*;
use menilla_assets::{
    source_light_gpu::SourceLightBindings,
    static_gx::{Item, PlacementTransform, Shade},
};
use myth::resources::{AlphaMode, RenderableMaterialTrait, Side};
use outdoor_regions::OutdoorPart;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct OutdoorGxMaterialStamp {
    asset: (u32, u64),
    // Completed Myth publication revisions are even. Store revision | 1
    // after a full match so zero remains the cold value.
    verified: AtomicU64,
}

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
        let (constant_materials, parts) = model_parts(scene, assets, root, model, Some(instance));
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
            let (private_material, version, identity) =
                assets.materials.get_entry_with_identity(mesh.material)?;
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
                geometry: part.geometry,
                geometry_epoch: part.geometry_epoch,
                geometry_bound: part.geometry_bound,
                material: mesh.material,
                gx_material: OutdoorGxMaterialStamp {
                    asset: (version, identity),
                    ..Default::default()
                },
                texture: private.map(),
                source: part.source,
                constant,
            });
        }
        Some(leaves)
    }
}

/// Select immutable inputs once per region membership change. Eligibility for
/// ordinary distance/portal publication is wider than eligibility for baking.
pub(super) fn outdoor_gx_source(
    part: &OutdoorPart,
    assets: &AssetServer,
    absolute: Affine3A,
    shade: ShadeSelector,
) -> Option<RetainedDrawPart> {
    let source = &part.source;
    let shade = match shade {
        ShadeSelector::Matte => Shade::Matte,
        ShadeSelector::Shaded => Shade::Shaded,
        _ => return None,
    };
    let cutout = source.blend == benilla_formats::ModelBlend::AlphaTest;
    if source.interior
        || !matches!(source.fog_policy, benilla_formats::FogPolicy::Scene | benilla_formats::FogPolicy::Off)
        || source.positions.is_empty()
        || source.normals.len() != source.positions.len()
        || source.uvs.len() != source.positions.len()
        || part.texture.is_some() != source.texture.is_some()
        || (part.texture.is_some() && source.wrap_x != source.wrap_y)
        // Ordinary M2 cutout multiplies the sampled alpha by the vertex alpha.
        // The GX cutout threshold is evaluated on the texel alone.
        || source.vertex_colors.iter().any(|color| {
            (cutout && color[3] != 1.)
                || (source.emissive && !color[..3].iter().all(|value| (0.0..=1.0).contains(value)))
        })
    {
        return None;
    }
    let bound = part.geometry_bound?;
    if !absolute.is_finite() || !bound.is_finite() {
        return None;
    }
    let (scale, rotation, position) = absolute.to_scale_rotation_translation();
    let transform = PlacementTransform {
        translation: position.as_dvec3(),
        rotation,
        scale,
    };
    if !transform.valid()
        || !absolute.abs_diff_eq(
            Affine3A::from_scale_rotation_translation(scale, rotation, position),
            1e-5,
        )
        || !outdoor_gx_geometry(part, assets)
    {
        return None;
    }
    Some(RetainedDrawPart {
        node: part.node,
        draw: myth::renderer::OpaqueDrawIdentity {
            node: part.node,
            geometry: part.geometry,
            material: part.material,
        },
        item: Item {
            id: 0,
            geometry: source.clone(),
            transform,
            texture: part.texture,
            shade,
            wmo: None,
            probe_slot: None,
            selection: None,
            cutout,
            two_sided: source.two_sided,
        },
    })
}

fn outdoor_gx_geometry(part: &OutdoorPart, assets: &AssetServer) -> bool {
    let Some((geometry, version, identity)) =
        assets.geometries.get_entry_with_identity(part.geometry)
    else {
        return false;
    };
    part.geometry_epoch == Some((version, identity))
        && geometry.topology == myth::wgpu::PrimitiveTopology::TriangleList
        && geometry.morph_target_count() == 0
        && geometry.draw_range.start == 0
        && geometry.draw_range.end as usize >= part.source.indices.len()
        && geometry
            .index_attribute()
            .is_some_and(|indices| indices.count as usize == part.source.indices.len())
        && part.geometry_bound.is_some_and(|bound| {
            bound.min == geometry.bounding_box.min && bound.max == geometry.bounding_box.max
        })
}

/// Verify the exact ordinary leaf before it can give up main colour and depth.
/// Its geometry, shadow caster and pick owner stay attached to the scene.
pub(super) fn outdoor_gx_drawn(
    part: &OutdoorPart,
    saved: &RetainedDrawPart,
    scene: &Scene,
    assets: &AssetServer,
    origin: Vec3,
    shade: ShadeSelector,
    lights: &Arc<SourceLightBindings>,
) -> bool {
    let Some(mesh) = scene.mesh(part.node) else {
        return false;
    };
    if !mesh.visible
        || mesh.geometry != saved.draw.geometry
        || mesh.material != saved.draw.material
        || mesh.render_order != 0
        || mesh.morph_generation() != 0
        || scene.skins.get(part.node).is_some()
        || assets.geometries.get_version_and_identity(part.geometry) != part.geometry_epoch
    {
        return false;
    }
    if let Some(handle) = saved.item.texture {
        let expected_mode = if part.source.wrap_x {
            myth::wgpu::AddressMode::Repeat
        } else {
            myth::wgpu::AddressMode::ClampToEdge
        };
        if !assets.textures.get(handle).is_some_and(|texture| {
            texture.sampler.address_mode_u == expected_mode
                && texture.sampler.address_mode_v == expected_mode
        }) {
            return false;
        }
    }
    let Some((material, version, identity)) =
        assets.materials.get_entry_with_identity(mesh.material)
    else {
        return false;
    };
    if (version, identity) != part.gx_material.asset {
        return false;
    }
    let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
        return false;
    };
    let Some(revision) = surface.publication_gate().idle_revision() else {
        return false;
    };
    if surface
        .source_lighting_bindings()
        .is_none_or(|owner| !Arc::ptr_eq(owner, lights))
        || surface.source_origin() != origin.extend(0.)
    {
        return false;
    }
    let stamp = revision | 1;
    if part.gx_material.verified.load(Ordering::Relaxed) == stamp {
        return surface.publication_gate().idle_revision() == Some(revision);
    }
    if surface.map() != saved.item.texture || surface.stage1_map().is_some() {
        return false;
    }
    let settings = material.settings();
    let alpha = if saved.item.cutout {
        AlphaMode::Mask
    } else {
        AlphaMode::Opaque
    };
    let side = if saved.item.two_sided {
        Side::Double
    } else {
        Side::Front
    };
    if settings.alpha_mode != alpha
        || settings.side != side
        || !settings.depth_write
        || !settings.depth_test
        || settings.alpha_to_coverage
        || settings.blend_state.is_some()
        || material.pipeline_overrides()
            != (myth::resources::material::MaterialPipelineOverrides {
                transparent_sort_bias: Some(0.),
                ..Default::default()
            })
    {
        return false;
    }
    let contract = ModelMaterialContract::from_mesh(
        &part.source,
        MaterialContext {
            shade,
            ..Default::default()
        },
    );
    let source = &contract.uniforms;
    let u = surface.uniforms();
    let matched = u.source_enabled == 1
        && u.source_anchor == Vec4::ZERO
        && u.source_tag == 0
        && u.instance == Vec4::ONE
        && u.color == Vec4::ONE
        && u.highlight == Vec4::ZERO
        && u.tint == Vec4::from_array(source.tint)
        && u.model_flags == Vec4::from_array(source.model_flags)
        && u.sun_scale == Vec4::from_array(source.sun_scale)
        && u.sidn == Vec4::from_array(source.sidn)
        && u.clutter_fade == Vec4::from_array(source.clutter_fade)
        && u.modes
            == Vec4::new(
                source.clutter_fade[2],
                source.stage1[0],
                source.stage1[1],
                source.stage1[2],
            )
        && u.uv_offset == Vec4::ZERO
        && u.uv_affine == Vec4::ZERO
        && u.stage1_uv_offset == Vec4::ZERO
        && u.stage1_uv_affine == Vec4::ZERO
        && u.alpha_test == contract.alpha_reference.unwrap_or(0.)
        && surface.publication_gate().idle_revision() == Some(revision);
    if matched {
        part.gx_material.verified.store(stamp, Ordering::Relaxed);
    }
    matched
}
