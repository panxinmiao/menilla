use super::*;
use menilla_assets::{
    source_light_gpu::{PlacementAlphaSlot, SourceLightBindings},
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
    /// Only called for a MODD owned by a fixed map WMO, after its ordinary
    /// model, referrer groups and placed lighting recipe have been installed.
    pub(crate) fn group_static_wmo_doodad(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        root: NodeHandle,
        origin: Vec3,
        lights: &Arc<SourceLightBindings>,
    ) {
        let Some(&index) = self.binding_indices.get(&root) else {
            return;
        };
        let binding = &self.bindings[index];
        let Some(prop) = &binding.prop_light else {
            return;
        };
        let model = &binding.resources.model;
        let Some(path) = benilla_formats::m2_file_name(&model.path) else {
            return;
        };
        if prop.groups.is_empty()
            || self.m2.get(&path.to_ascii_lowercase())
                .is_none_or(|input| !input.lights.is_empty())
            || binding.exact_parts != Some(scene.id())
            || binding.early_assets.is_none()
            || binding.parts.len() != model.drawable_batches
        {
            return;
        }
        // The portal test uses the referring rooms even for animated mesh and
        // particle hosts. Only a proven rigid draw has a fixed geometric bound.
        let bound = if model.source_static_cell_eligible()
            && model.native_cell_source_is_current(assets)
            && scene.animation_mixers.get(root).is_none()
        {
            static_wmo_doodad_bounds(binding, scene, assets, origin, lights)
        } else {
            None
        };
        self.wmo_prop_regions
            .adopt(index, root, prop.placement, Arc::clone(&prop.groups), bound);
    }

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
        lights: &Arc<SourceLightBindings>,
        fades: bool,
    ) -> Option<(Vec<outdoor_regions::OutdoorPart>, Option<PlacementAlphaSlot>)> {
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
        let mut fade_materials = Vec::new();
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
            if !Arc::ptr_eq(source.source_lighting_bindings()?, lights)
                || !Arc::ptr_eq(private.source_lighting_bindings()?, lights)
                || private.has_placement_alpha()
            {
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
            let source = &part.source.mesh;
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
            if fades {
                fade_materials.push(private_material);
            }
        }
        // Validate the complete placement before assigning its private leaves
        // to one row. Never put an animated or externally owned batch in this table.
        let fade_slot = if fade_materials.is_empty() {
            None
        } else {
            let slot = lights.placement_alphas.allocate();
            for material in fade_materials {
                if !material.as_custom::<WowSurfaceMaterial>()?.bind_placement_alpha(&slot) {
                    return None;
                }
            }
            Some(slot)
        };
        Some((leaves, fade_slot))
    }
}

/// The room box must enclose the actual draw, including any protrusion past
/// the authored MOGI bounds. Read local TRS because a streamed child can land
/// before the scene has propagated its first world transform.
fn static_wmo_doodad_bounds(
    binding: &ModelBinding,
    scene: &Scene,
    assets: &AssetServer,
    origin: Vec3,
    lights: &Arc<SourceLightBindings>,
) -> Option<Aabb> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for part in &binding.parts {
        let mesh = scene.mesh(part.node)?;
        if part.constant.is_none()
            || part.source.mesh.billboard.is_some()
            || part.source.mesh.welded_billboard
            || mesh.geometry != part.geometry
            || mesh.material != part.material
            || mesh.morph_generation() != 0
            || scene.skins.get(part.node).is_some()
        {
            return None;
        }
        // This surface runs the same source eye-depth discard in its color
        // and depth shaders, with the actual world's farclip uniform.
        let material = assets.materials.get(mesh.material)?;
        let surface = material.as_custom::<WowSurfaceMaterial>()?;
        let uniforms = surface.uniforms();
        if uniforms.source_enabled != 1
            || uniforms.model_flags.x != 0.
            || uniforms.sun_scale.y != 0.
            || (uniforms.modes.x as u16 & menilla_assets::model_material::SKY_DEPTH) != 0
            || !Arc::ptr_eq(surface.source_lighting_bindings()?, lights)
        {
            return None;
        }
        let geometry = part.geometry_bound?;
        if !geometry.is_finite() || geometry.min.cmpgt(geometry.max).any() {
            return None;
        }
        let world = crate::runtime::source_visibility::live_world(scene, part.node)?;
        let bound = geometry.transform(&world);
        if !bound.is_finite() {
            return None;
        }
        min = min.min(bound.min + origin);
        max = max.max(bound.max + origin);
    }
    // Include the rounding error of the rebased and unrebased transforms when
    // a box lies on a frustum or far plane.
    let pad = (min.abs().max(max.abs()).max(origin.abs()) + Vec3::ONE) * (8. * f32::EPSILON);
    let bound = Aabb::from_min_max(min - pad, max + pad);
    (bound.center.is_finite() && bound.half_extents.is_finite()).then_some(bound)
}

/// Select immutable inputs once per region membership change. Eligibility for
/// ordinary distance/portal publication is wider than eligibility for baking.
pub(super) fn outdoor_gx_source(
    part: &OutdoorPart,
    assets: &AssetServer,
    absolute: Affine3A,
    shade: ShadeSelector,
) -> Option<RetainedDrawPart> {
    let source = &part.source.mesh;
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
        && geometry.draw_range.end as usize >= part.source.mesh.indices.len()
        && geometry
            .index_attribute()
            .is_some_and(|indices| indices.count as usize == part.source.mesh.indices.len())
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
        let expected_mode = if part.source.mesh.wrap_x {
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
    let contract = &part.source.materials.steady;
    let source = &contract.uniforms;
    let mut sun_scale = Vec4::from_array(source.sun_scale);
    sun_scale.x = shade.value();
    let u = surface.uniforms();
    let matched = u.source_enabled == 1
        && u.source_anchor == Vec4::ZERO
        && u.source_tag == 0
        && u.instance == Vec4::ONE
        && u.color == Vec4::ONE
        && u.highlight == Vec4::ZERO
        && u.tint == Vec4::from_array(source.tint)
        && u.model_flags == Vec4::from_array(source.model_flags)
        && u.sun_scale == sun_scale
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
