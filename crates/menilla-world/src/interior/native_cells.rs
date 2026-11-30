//! Actual native mesh owners. Logical source leaves stay in their existing
//! room bindings; this Vec is the render ownership/membership, not a pick cache.
use super::*;
use menilla_assets::{
    source_light_gpu::SourceLightBindings,
    static_gx::{
        self, Item, ItemState, NativeCellMaterialKey, NativeCellMember, PlacementTransform,
        PublishedNativeCell, Shade,
    },
};
use myth::resources::{Material, Mesh, RenderableMaterialTrait};

pub(super) struct LogicalCellPart {
    pub mesh: Mesh,
    pub parent: NodeHandle,
}
pub(super) struct NativeMaterialLease {
    assets: AssetServer,
    handle: MaterialHandle,
}
impl Drop for NativeMaterialLease {
    fn drop(&mut self) {
        self.assets.materials.remove(self.handle);
    }
}
struct Member {
    root: NodeHandle,
    batch: usize,
    world: Affine3A,
    material_bytes: Vec<u8>,
    material_epoch: (u32, u64),
    material_version: u64,
    shade: f32,
    record: Option<NativeCellMember>,
}
pub(super) struct NativeCell {
    tile: (u32, u32),
    coordinate: (i32, i32),
    key: NativeCellMaterialKey,
    node: NodeHandle,
    items: Vec<Item>,
    members: Vec<Member>,
    sources: Vec<PublishedModel>,
    published: Arc<PublishedNativeCell>,
    origin: Vec3,
    assets: AssetServer,
}
struct Addition {
    key: NativeCellMaterialKey,
    item: Item,
    member: Member,
    surface: WowSurfaceMaterial,
}
const MAX_ITEMS: usize = 32;

impl WorldRooms {
    /// Actual render owners containing source leaves from distinct MDDF roots.
    /// Diagnostic read only: at most 32 existing members, no auxiliary table.
    #[cfg(test)]
    pub(crate) fn native_cell_cross_root_owners(&self) -> usize {
        self.native_cells
            .iter()
            .filter(|cell| {
                cell.members.first().is_some_and(|first| {
                    cell.members.iter().any(|member| member.root != first.root)
                })
            })
            .count()
    }
    pub(crate) fn has_native_cells(&self) -> bool {
        !self.native_cells.is_empty()
    }
    /// This native-only factory runs before ordinary mesh instantiation. Its
    /// source predicate is intentionally narrower than the generic model API.
    /// Unknown/edited/fading inputs leave Scene unchanged and use the old path.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instantiate_native_cell_model(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        model: &PublishedModel,
        tile: Option<(u32, u32)>,
        at: [f32; 3],
        rotation: [f32; 3],
        scale: f32,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
        ground_shade: Option<ShadeSelector>,
    ) -> Result<Option<NodeHandle>> {
        if cfg!(target_arch = "wasm32")
            || std::env::var("WOW_NATIVE_STATIC_CELLS").as_deref() != Ok("1")
        {
            return Ok(None);
        }
        let (Some(tile), Some(ground_shade)) = (tile, ground_shade) else { return Ok(None) };
        if !model.source_static_cell_eligible() || !scale.is_finite() || scale <= 0. {
            return Ok(None);
        }
        // The pinned source distance-fade law is identically one above 7 yd.
        // The outdoor region owner handles smaller models and their fade bands.
        let (radius, _) = source_world_lights::m2_fade(&model.authored_bounds, scale);
        if model.authored_bounds.is_none() || !radius.is_finite() || radius <= 7. {
            return Ok(None);
        }
        if benilla_formats::m2_file_name(&model.path)
            .and_then(|path| self.m2.get(&path.to_ascii_lowercase()))
            .is_some_and(|input| !input.lights.is_empty())
        {
            return Ok(None);
        }
        let Some(templates) = model.native_cell_mesh_templates(assets) else {
            return Ok(None);
        };
        let transform = PlacementTransform {
            translation: menilla_assets::wow_to_myth(at).as_dvec3(),
            rotation: crate::coords::placement_rotation(rotation),
            scale: Vec3::splat(scale),
        };
        if !transform.valid() {
            return Ok(None);
        }
        let coordinate = (
            (transform.translation.x / static_gx::CELL_SIZE as f64).floor() as i32,
            (transform.translation.z / static_gx::CELL_SIZE as f64).floor() as i32,
        );
        let mut additions = Vec::new();
        for (batch, mesh) in templates {
            if !mesh.visible
                || !mesh.cast_shadows
                || !mesh.receive_shadows
                || mesh.render_order != 0
                || mesh.morph_generation() != 0
            {
                return Ok(None);
            }
            let Some(source) = model.published_batch(batch) else {
                return Ok(None);
            };
            let raw = source.mesh.clone();
            let Some(form) = model.source_form_admission(batch) else {
                return Ok(None);
            };
            if MaterialAnimation::for_model(
                &raw,
                0.,
                ModelAnimationKind::PlacedDoodad,
                !model.clips.is_empty(),
                false,
            )
            .current()
            .alpha
                != 1.
            {
                return Ok(None);
            }
            let Some((material, version, identity)) =
                assets.materials.get_entry_with_identity(mesh.material)
            else {
                return Ok(None);
            };
            let Some(original) = material.as_custom::<WowSurfaceMaterial>() else {
                return Ok(None);
            };
            // A map placement owns this instance's draw alpha independently
            // of its uniform and material revision. It is never a cell template.
            if original.has_placement_alpha() {
                return Ok(None);
            }
            if !original
                .source_lighting_bindings()
                .is_some_and(|owner| Arc::ptr_eq(owner, &lights))
            {
                return Ok(None);
            }
            let Some(before) = original.publication_gate().idle_revision() else {
                return Ok(None);
            };
            // Generated Clone owns one coherent publication read and creates
            // an independent primary buffer/gate. Revalidate that same read
            // window without nesting a second publication read around Clone.
            let captured = original.clone();
            if original.publication_gate().idle_revision() != Some(before) {
                return Ok(None);
            }
            let material_version = captured.version();
            let material_bytes = {
                let u = captured.uniforms();
                bytemuck::bytes_of(&*u).to_vec()
            };
            let surface = &captured;
            // These values have per-instance owners on the ordinary route.
            // The first static slice accepts only their unchanged canonical
            // state; authored color/tint/UV remain in the complete material key.
            let selector = {
                let u = surface.uniforms();
                if u.instance.w != 1.
                    || u.source_enabled != 1
                    || u.source_origin != origin.extend(0.)
                    || u.highlight != Vec4::ZERO
                    || u.source_anchor != Vec4::ZERO
                    || u.source_tag != 0
                    || u.model_flags.z != 0.
                {
                    return Ok(None);
                }
                u.sun_scale.x
            };
            if ![ShadeSelector::Lit, ShadeSelector::Matte, ShadeSelector::Shaded]
                .iter().any(|s| s.value() == selector) {
                return Ok(None);
            }
            let shade = match ground_shade {
                ShadeSelector::Matte => Shade::Matte,
                ShadeSelector::Shaded => Shade::Shaded,
                _ => return Ok(None),
            };
            let surface = surface.clone().with_source_lighting(lights.clone());
            surface.set_source_origin(origin.extend(0.));
            // Group by this placement's ground shade. material_bytes above
            // still watches the unmodified prefab for edits and fallback.
            surface.uniforms_mut().sun_scale.x = ground_shade.value();
            let Some(key) =
                static_gx::native_cell_material_key(&raw, form, surface.map(), shade, &surface)
            else {
                return Ok(None);
            };
            additions.push(Addition {
                key,
                item: Item {
                    id: 0,
                    geometry: raw,
                    transform,
                    texture: surface.map(),
                    shade,
                    wmo: None,
                    probe_slot: None,
                    selection: None,
                    cutout: source.materials.steady.alpha_lane == AlphaLane::Mask,
                    two_sided: source.materials.steady.two_sided,
                },
                member: Member {
                    root: NodeHandle::default(),
                    batch,
                    world: Affine3A::IDENTITY,
                    material_bytes,
                    material_epoch: (version, identity),
                    material_version,
                    shade: ground_shade.value(),
                    record: None,
                },
                surface,
            });
        }
        if additions.is_empty() || additions.len() > MAX_ITEMS {
            return Ok(None);
        }
        let Some((root, parts)) = model.instantiate_native_cell_logical(scene, assets)? else {
            return Ok(None);
        };
        scene
            .edit_node(root)
            .set_position_vec(menilla_assets::wow_to_myth(at) - origin)
            .set_rotation(transform.rotation)
            .set_scale(scale);
        // Create all replacement resources before taking ownership of the root.
        // If a bake fails, the old factory is still available to the caller.
        let result = (|| -> Result<()> {
            let mut prepared = Vec::new();
            for mut addition in additions {
                addition.member.root = root;
                let node = parts
                    .batches()
                    .iter()
                    .find(|(batch, _)| *batch == addition.member.batch)
                    .unwrap()
                    .1;
                addition.member.world = crate::runtime::source_visibility::live_world(scene, node)
                    .context("logical source transform missing")?;
                anyhow::ensure!(
                    Some(addition.member.world)
                        == crate::runtime::source_visibility::live_world(scene, root),
                    "native cell source batch has a local transform"
                );
                let existing = self
                    .native_cells
                    .iter()
                    .enumerate()
                    .find_map(|(index, cell)| {
                        (cell.tile == tile
                            && cell.coordinate == coordinate
                            && cell.key == addition.key
                            && cell.items.len() < MAX_ITEMS
                            && !prepared.iter().any(|entry: &PreparedCell| {
                                entry.existing == Some(index) && entry.items.len() >= MAX_ITEMS
                            }))
                        .then_some(index)
                    });
                // A model can have several identical-key batches. Fold pending
                // additions too, so no group creates one mesh per input batch.
                let pending = prepared.iter().position(|entry: &PreparedCell| {
                    entry.existing == existing
                        && entry.key == addition.key
                        && entry.items.len() < MAX_ITEMS
                });
                if let Some(index) = pending {
                    let entry = &mut prepared[index];
                    addition.item.id = entry.items.len() as u64;
                    entry.items.push(addition.item);
                    entry.members.push(addition.member);
                    continue;
                }
                let (mut items, mut members, mut sources) = if let Some(index) = existing {
                    let cell = &self.native_cells[index];
                    (
                        cell.items.clone(),
                        cell.members.iter().map(Member::copy).collect(),
                        cell.sources.clone(),
                    )
                } else {
                    (Vec::new(), Vec::new(), Vec::new())
                };
                addition.item.id = items.len() as u64;
                items.push(addition.item);
                members.push(addition.member);
                sources.push(model.clone());
                prepared.push(PreparedCell {
                    existing,
                    key: addition.key,
                    items,
                    members,
                    sources,
                    surface: addition.surface,
                    published: None,
                });
            }
            for entry in &mut prepared {
                let region = Arc::new(static_gx::bake_region(&entry.items)?);
                let states = region
                    .draws
                    .iter()
                    .map(|_| ItemState::default())
                    .collect::<Vec<_>>();
                let published = Arc::new(PublishedNativeCell::publish(
                    assets,
                    region,
                    entry.surface.clone(),
                    entry.sources.clone(),
                    &states,
                )?);
                for (index, draw) in published.region().draws.iter().enumerate() {
                    entry.members[draw.id as usize].record = published.member(index);
                }
                entry.published = Some(published);
            }
            self.bind_model_with_parts(scene, assets, root, model, None, None, parts)?;
            for mut entry in prepared {
                let published = entry.published.take().unwrap();
                let node = scene.create_node();
                scene.push_root_node(node);
                scene
                    .edit_node(node)
                    .set_position_vec(published.origin() - origin);
                scene.set_mesh(node, published.mesh());
                let next = NativeCell {
                    tile,
                    coordinate,
                    key: entry.key,
                    node,
                    items: entry.items,
                    members: entry.members,
                    sources: entry.sources,
                    published,
                    origin,
                    assets: assets.clone(),
                };
                if let Some(index) = entry.existing {
                    let previous = std::mem::replace(&mut self.native_cells[index], next);
                    scene.remove_node(previous.node);
                } else {
                    self.native_cells.push(next);
                }
            }
            Ok(())
        })();
        if let Err(_unsupported) = result {
            scene.remove_node(root);
            return Ok(None);
        }
        Ok(Some(root))
    }

    /// Current gates update one existing native material per cell. A real
    /// source edit or alpha override restores the entire cell in this frame.
    pub(super) fn update_native_cells(&mut self, scene: &mut Scene, origin: Vec3) -> Result<()> {
        self.settle_native_cells(scene, origin, true)
    }
    pub(crate) fn restore_native_cells_before_queries(
        &mut self,
        scene: &mut Scene,
        origin: Vec3,
    ) -> Result<()> {
        self.settle_native_cells(scene, origin, false)
    }
    fn settle_native_cells(
        &mut self,
        scene: &mut Scene,
        origin: Vec3,
        publish_states: bool,
    ) -> Result<()> {
        if self.native_cells.is_empty() {
            return Ok(());
        }
        // One coherent request for this settle, without cross-frame state.
        let cells_enabled = std::env::var("WOW_NATIVE_STATIC_CELLS").as_deref() == Ok("1");
        let mut cells = std::mem::take(&mut self.native_cells);
        let mut index = 0;
        let mut force_ordinary = false;
        while index < cells.len() {
            let cell = &cells[index];
            let mut restore = force_ordinary || cell.origin != origin || !cells_enabled;
            let mut alive = false;
            for member in &cell.members {
                let Some(binding) = self.binding(member.root) else {
                    if publish_states
                        && member
                            .record
                            .as_ref()
                            .is_none_or(|record| record.kill().is_err())
                    {
                        restore = true;
                        break;
                    }
                    continue;
                };
                let Some(part) = binding.parts.iter().find(|part| part.batch == member.batch)
                else {
                    restore = true;
                    break;
                };
                if !logical_scope_current(binding, scene) {
                    // A mixed query's old root walker must see every physical
                    // source after ownership changed, including its new parent.
                    // One rare edit retires this world's current native cells;
                    // no second geometry walker or sticky root cache is added.
                    force_ordinary = true;
                    restore = true;
                    break;
                }
                let Some(logical) = part.logical.as_ref() else {
                    restore = true;
                    break;
                };
                let Some(_node) = scene.node(part.node) else {
                    if publish_states
                        && member
                            .record
                            .as_ref()
                            .is_none_or(|record| record.kill().is_err())
                    {
                        restore = true;
                        break;
                    }
                    continue;
                };
                alive = true;
                let gate = part.last_published.unwrap_or_default();
                let geometry_current = cell
                    .assets
                    .geometries
                    .get_entry_with_identity(part.geometry)
                    .is_some_and(|(_, v, id)| part.geometry_epoch == Some((v, id)));
                let material_current = cell
                    .assets
                    .materials
                    .get_entry_with_identity(part.material)
                    .is_some_and(|(material, v, id)| {
                        (v, id) == member.material_epoch
                            && material
                                .as_custom::<WowSurfaceMaterial>()
                                .is_some_and(|surface| {
                                    let Some(_publication) = surface.publication_gate().try_read()
                                    else {
                                        return false;
                                    };
                                    // This concrete generated material publishes settings,
                                    // texture/channel and pipeline overrides through this
                                    // topology version. Uniform content remains separate.
                                    if surface.version() != member.material_version {
                                        return false;
                                    }
                                    let u = surface.uniforms();
                                    bytemuck::bytes_of(&*u) == member.material_bytes.as_slice()
                                })
                    });
                if !within_owner(self, scene, part.node, member.root)
                    || scene.mesh(part.node).is_some()
                    || !geometry_current
                    || !material_current
                    || !binding
                        .resources
                        .model
                        .native_cell_source_is_current(&cell.assets)
                    || crate::runtime::source_visibility::live_world(scene, part.node)
                        != Some(member.world)
                    || binding.body_alpha.is_some_and(|a| a != 1.)
                    || binding.body_tint.is_some()
                    || binding.despawn_alpha.is_some()
                    || !binding.despawn_nodes.is_empty()
                    || gate.alpha != 1.
                    || gate.body_alpha.is_some_and(|a| a != 1.)
                    || gate.body_tint.is_some()
                    || gate.despawn
                    || gate.despawn_constant.is_some()
                    || gate.interior == Some(true)
                    || gate.slot.is_some_and(|slot| slot >= 8192)
                    || gate.shade.is_some_and(|shade| shade != member.shade)
                {
                    restore = true;
                    break;
                }
                if publish_states {
                    let state = ItemState {
                        drawn: logical_visible(scene, part.node)
                            && logical.mesh.visible
                            && gate.visible,
                        interior_fog: gate.fog,
                        probe_slot: gate.slot.unwrap_or(0),
                        shade_byte: gate.shade_byte,
                    };
                    if member
                        .record
                        .as_ref()
                        .is_none_or(|record| record.set(state).is_err())
                    {
                        restore = true;
                        break;
                    }
                }
            }
            if force_ordinary && index > 0 {
                index = 0;
                continue;
            }
            if restore {
                for member in &cell.members {
                    let Some(binding) = self.binding_mut(member.root) else {
                        continue;
                    };
                    let Some(part) = binding
                        .parts
                        .iter_mut()
                        .find(|part| part.batch == member.batch)
                    else {
                        continue;
                    };
                    let Some(logical) = part.logical.take() else {
                        continue;
                    };
                    if scene.node(part.node).is_none() {
                        continue;
                    }
                    // Preserve a real editor-installed mesh/material. Ordinary
                    // authored templates get an independent material lease so
                    // no room writer mutates another placement's canonical GPU input.
                    let mut mesh = scene.mesh(part.node).cloned().unwrap_or(logical.mesh);
                    let own = cell
                        .assets
                        .materials
                        .get(mesh.material)
                        .and_then(|original| {
                            original.as_custom::<WowSurfaceMaterial>().map(|surface| {
                                cell.assets
                                    .materials
                                    .add(Material::new_custom(surface.clone()))
                            })
                        });
                    if let Some(material) = own {
                        mesh.material = material;
                        part.native_material = Some(NativeMaterialLease {
                            assets: cell.assets.clone(),
                            handle: material,
                        });
                    }
                    part.material = mesh.material;
                    scene.set_mesh(part.node, mesh);
                    let mut gate = part.last_published.unwrap_or_default();
                    gate.body_alpha = binding.body_alpha;
                    gate.body_tint = binding.body_tint;
                    gate.despawn = binding.despawn_alpha.is_some()
                        || binding.despawn_nodes.contains(&part.node);
                    publish_part(
                        scene,
                        &cell.assets,
                        part.node,
                        part.material,
                        &part.source.materials,
                        part.constant.as_mut(),
                        gate,
                        #[cfg(feature = "scene-profile")]
                        None,
                    );
                    binding.writer_memo.invalidate();
                }
                for member in &cell.members {
                    if let Some(binding) = self.binding(member.root) {
                        let nodes = binding
                            .parts
                            .iter()
                            .map(|part| (part.batch, part.node))
                            .collect::<Vec<_>>();
                        binding.resources.model.install_native_cell_fallback_order(
                            scene,
                            member.root,
                            &nodes,
                        );
                    }
                }
                scene.remove_node(cell.node);
                cells.remove(index);
            } else if alive {
                if !publish_states {
                    index += 1;
                    continue;
                }
                // All members wrote the existing pending records by the
                // exact draw slot assigned at bake. One changed-only publish.
                cell.published.flush_states();
                index += 1;
            } else {
                scene.remove_node(cell.node);
                cells.remove(index);
            }
        }
        self.native_cells = cells;
        Ok(())
    }
}
struct PreparedCell {
    existing: Option<usize>,
    key: NativeCellMaterialKey,
    items: Vec<Item>,
    members: Vec<Member>,
    sources: Vec<PublishedModel>,
    surface: WowSurfaceMaterial,
    published: Option<Arc<PublishedNativeCell>>,
}
impl Member {
    fn copy(&self) -> Self {
        Self {
            root: self.root,
            batch: self.batch,
            world: self.world,
            material_bytes: self.material_bytes.clone(),
            material_epoch: self.material_epoch,
            material_version: self.material_version,
            shade: self.shade,
            record: self.record.clone(),
        }
    }
}

fn within_owner(rooms: &WorldRooms, scene: &Scene, leaf: NodeHandle, root: NodeHandle) -> bool {
    let mut current = Some(leaf);
    for _ in 0..=scene.nodes().len() {
        let Some(node) = current else { return false };
        if node == root {
            return true;
        }
        if rooms.is_model_root(node) {
            return false;
        }
        current = scene.node(node).and_then(|node| node.parent());
    }
    false
}

fn logical_visible(scene: &Scene, leaf: NodeHandle) -> bool {
    let mut current = Some(leaf);
    for _ in 0..=scene.nodes().len() {
        let Some(node) = current else { return true };
        let Some(view) = scene.node(node) else {
            return false;
        };
        if !view.visible {
            return false;
        }
        current = view.parent();
    }
    false
}

fn logical_scope_current(binding: &ModelBinding, scene: &Scene) -> bool {
    let Some(source_root) = binding
        .parts
        .iter()
        .find_map(|part| part.logical.as_ref().map(|part| part.parent))
    else {
        return false;
    };
    let Some(virtual_root) = scene.node(binding.root) else {
        return false;
    };
    let Some(root) = scene.node(source_root) else {
        return false;
    };
    virtual_root.children() == [source_root]
        && root.parent() == Some(binding.root)
        && root.children().len() == binding.parts.len()
        && root
            .children()
            .iter()
            .zip(&binding.parts)
            .all(|(&node, part)| {
                node == part.node
                    && scene.node(node).is_some_and(|node| {
                        node.parent() == Some(source_root) && node.children().is_empty()
                    })
            })
}

#[cfg(test)]
impl WorldRooms {
    pub(crate) fn native_cell_root_source_visible(&self, scene: &Scene, root: NodeHandle) -> bool {
        self.binding(root).is_some_and(|binding| {
            binding.parts.iter().any(|part| {
                part.logical.is_some()
                    && part.last_published.is_some_and(|gate| gate.visible)
                    && logical_visible(scene, part.node)
            })
        })
    }
    /// Read-only existing CPU publication/record witness. No gates or GPU writes.
    pub(crate) fn native_cell_pixel_witness(
        &self,
        scene: &Scene,
        selected: NodeHandle,
    ) -> serde_json::Value {
        let (mut members, mut drawn, mut selected_drawn) = (0usize, 0usize, 0usize);
        let mut selected_parts = Vec::new();
        let mut selected_cells = Vec::new();
        for cell in &self.native_cells {
            let records = cell
                .assets
                .materials
                .get(cell.published.mesh().material)
                .and_then(|material| {
                    material
                        .as_custom::<menilla_assets::static_gx::NativeStaticCellMaterial>()
                        .and_then(|material| material.shared_storage_binding_snapshot())
                })
                .and_then(|snapshot| snapshot.storage.last().cloned());
            let flags = records.as_ref().map(|records| {
                records
                    .bytes()
                    .chunks_exact(16)
                    .map(|row| u32::from_le_bytes(row[12..16].try_into().unwrap()))
                    .collect::<Vec<_>>()
            });
            let mut selected_member = false;
            for (index, member) in cell.members.iter().enumerate() {
                members += 1;
                let slot = cell
                    .published
                    .region()
                    .draws
                    .iter()
                    .position(|draw| draw.id == index as u64);
                let flag = slot.and_then(|slot| flags.as_ref()?.get(slot).copied());
                let enabled = flag.is_some_and(|flag| flag & 1 == 0);
                drawn += usize::from(enabled);
                if member.root != selected {
                    continue;
                }
                selected_member = true;
                selected_drawn += usize::from(enabled);
                let part = self.binding(member.root).and_then(|binding| {
                    binding.parts.iter().find(|part| part.batch == member.batch)
                });
                selected_parts.push(serde_json::json!({
                    "batch":member.batch,"record_slot":slot,"record_flags":flag,"record_drawn":enabled,
                    "node_visible":part.and_then(|part|scene.node(part.node)).map(|node|node.visible),
                    "inherited_visible":part.map(|part|logical_visible(scene,part.node)),
                    "logical_mesh_visible":part.and_then(|part|part.logical.as_ref()).map(|logical|logical.mesh.visible),
                    "gate":part.and_then(|part|part.last_published).map(|gate|serde_json::json!({
                        "visible":gate.visible,"alpha":gate.alpha,"shade_byte":gate.shade_byte,
                        "fog":gate.fog,"probe":gate.slot})),
                }));
            }
            if selected_member {
                let mesh = cell.published.mesh();
                selected_cells.push(serde_json::json!({"items":cell.members.len(),
                    "node_visible":scene.node(cell.node).map(|node|node.visible),
                    "inherited_visible":logical_visible(scene,cell.node),
                    "mesh_visible":scene.mesh(cell.node).map(|mesh|mesh.visible),
                    "position":scene.world_transform(cell.node).map(|world|Vec3::from(world.translation).to_array()),
                    "region_origin":cell.published.origin().to_array(),
                    "region_bounds":[cell.published.region().min.to_array(),cell.published.region().max.to_array()],
                    "geometry_bounds":cell.assets.geometries.get(mesh.geometry).map(|geometry|format!("{:?}",geometry.bounding_box)),
                }));
            }
        }
        serde_json::json!({"owners":self.native_cells.len(),"members":members,"record_drawn":drawn,
            "selected_root":format!("{selected:?}"),"selected_record_drawn":selected_drawn,
            "selected_source_visible":self.native_cell_root_source_visible(scene,selected),
            "selected_root_visible":scene.node(selected).map(|node|node.visible),
            "selected_parts":selected_parts,"selected_cells":selected_cells})
    }
}
