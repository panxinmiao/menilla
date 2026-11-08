//! Independent worn-model emitters and ItemGlows from pinned equipment/spawn.rs/item_glow.rs.
//! Nodes are lifetime/attachment owners; glow meshes join the existing source HDR FX heap.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(super) struct PreparedEquipment {
    row: Value,
    model: kernel::Model,
    glows: Vec<(u16, Vec3, kernel::Model)>,
}
pub(super) struct EquipmentTemplate {
    row: Value,
    model: Arc<Model>,
    glows: Vec<(u16, Vec3, Arc<Model>)>,
}
#[derive(Clone)]
pub(super) struct EquipmentOwner {
    pub(super) wearer: NodeHandle,
    index: usize,
    identity: String,
    /// Only the item's own emitter clock can follow ranged flex; a glow runs its own loop.
    item: bool,
    flexes: bool,
    attached: bool,
    initially_visible: bool,
    binding: Option<crate::runtime::source_equipment::EquipmentHandle>,
}

pub(super) fn prepare(
    chain: &Chain,
    rows: &[Value],
    table: &mut kernel::prepare::TextureTable<'_>,
) -> Result<Vec<PreparedEquipment>> {
    let read = |path: &str| chain.read(path);
    let mut result = Vec::new();
    for row in rows {
        if row["source_particle_emitters"]
            .as_array()
            .is_some_and(Vec::is_empty)
            && row["source_ribbon_emitters"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && row["item_glow"]["effects"]
                .as_array()
                .is_none_or(Vec::is_empty)
        {
            continue;
        }
        let path = row["source_m2"]
            .as_str()
            .context("equipment FX model missing")?;
        let mut model =
            kernel::prepare::model(&read, &read, table, path, row["object_texture"].as_str())?;
        // Geometry is already part of the dressed body. Only external glow geometry is drawn here.
        model.meshes.clear();
        if let Ok(animation) = serde_json::from_value::<bf::equipment_animation::EquipmentAnimation>(
            row["source_equipment_animation"].clone(),
        ) {
            model.idle_seq = animation.idle_clip().map(|c| c.seq_index);
        }
        let mut glows = Vec::new();
        // Prepare the complete set before publication, including zero-mesh emitter-only models.
        for glow in row["item_glow"]["effects"].as_array().into_iter().flatten() {
            let path = glow["source_m2"]
                .as_str()
                .context("ItemVisualEffects model missing")?;
            let point: [f32; 3] = serde_json::from_value(glow["source_offset"].clone())?;
            let model = kernel::prepare::model(&read, &read, table, path, None)?;
            glows.push((
                glow["slot"].as_u64().context("item glow slot missing")? as u16,
                menilla_assets::wow_to_myth(point),
                model,
            ));
        }
        if !model.emitters.is_empty() || !model.ribbons.is_empty() || !glows.is_empty() {
            result.push(PreparedEquipment {
                row: row.clone(),
                model,
                glows,
            });
        }
    }
    Ok(result)
}

fn remap(model: &mut kernel::Model, map: &[usize]) {
    for mesh in &mut model.meshes {
        mesh.texture = map[mesh.texture];
        mesh.stage1_texture = mesh.stage1_texture.map(|i| map[i]);
    }
    super::preparation::remap_emitters(&mut model.emitters, map);
    for ribbon in &mut model.ribbons {
        ribbon.texture = map[ribbon.texture];
    }
}
fn model(mut source: kernel::Model, map: &[usize]) -> Arc<Model> {
    remap(&mut source, map);
    let radius = source.bounds.map_or(0., |b| b.sphere_radius);
    Arc::new(Model {
        path: source.path.clone(),
        skeleton: source.skeleton.clone(),
        clips: source
            .animations
            .iter()
            .map(|c| menilla_assets::ModelClip {
                name: format!("equipment_sequence_{}", c.seq_index),
                anim_id: c.anim_id,
                sequence: c.seq_index,
                duration: c.duration,
                looping: c.looping,
                events: c.events.clone(),
            })
            .collect(),
        idle: source
            .idle_seq
            .or_else(|| source.animations.first().map(|c| c.seq_index)),
        emitters: source.emitters.clone(),
        ribbons: source.ribbons.clone(),
        radius,
        center: source.bounds.map_or(Vec3::ZERO, |b| {
            menilla_assets::wow_to_myth(
                ((Vec3::from(b.bbox_min) + Vec3::from(b.bbox_max)) * 0.5).to_array(),
            )
        }),
        reach: source.bounds.map_or(radius, |b| b.vert_max_from_origin),
        source: Some(Arc::new(source)),
        equipment: Vec::new(),
    })
}
pub(super) fn register(prepared: &[PreparedEquipment], map: &[usize]) -> Vec<EquipmentTemplate> {
    prepared
        .iter()
        .map(|p| EquipmentTemplate {
            row: p.row.clone(),
            model: model(p.model.clone(), map),
            glows: p
                .glows
                .iter()
                .map(|(slot, point, source)| (*slot, *point, model(source.clone(), map)))
                .collect(),
        })
        .collect()
}

fn identity(row: &Value) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        row["inventory_slot"],
        row["held_slot"],
        row["side"],
        row["display_id"],
        row["source_m2"].as_str().unwrap_or("").to_ascii_lowercase()
    )
}

impl EffectsRuntime {
    /// Actor pose and prop writers must precede their FX in the same AfterAnimation phase.
    /// Reordering retains the actual host, pools, event clock and birth serial.
    pub fn order_after_pose(&self, scene: &mut Scene, wearer: NodeHandle) -> Result<()> {
        let binding = crate::runtime::source_equipment::binding(scene, wearer);
        let mut state = self.state.lock();
        for owner in state
            .hosts
            .values_mut()
            .filter_map(|h| h.equipment.as_mut())
            .filter(|owner| owner.wearer == wearer)
        {
            owner.binding = binding.clone();
        }
        let owners: Vec<_> = scene
            .behavior_instances()
            .filter_map(|b| {
                let logic = (b.logic() as &dyn std::any::Any).downcast_ref::<OwnerEffects>()?;
                if !Arc::ptr_eq(&logic.state, &self.state) {
                    return None;
                }
                let host = state.hosts.get(&logic.root)?;
                (logic.root == wearer
                    || host.equipment.as_ref().is_some_and(|e| e.wearer == wearer))
                .then(|| b.metadata().id.clone())
            })
            .collect();
        drop(state);
        for id in owners {
            anyhow::ensure!(
                scene.move_behavior_to_end(&id),
                "FX ordering requires an idle scene: {id}"
            );
        }
        Ok(())
    }

    /// Same authored prop keeps its pools/clock across a sheath reseat. Replacement frees it.
    pub fn redress_equipment(
        &self,
        scene: &mut Scene,
        _assets: &myth::assets::AssetServer,
        wearer: NodeHandle,
        camera: NodeHandle,
        published: &PublishedModel,
        clock: SharedSceneClock,
    ) -> Result<()> {
        self.rebind_equipment(scene, wearer, camera, published, clock)
    }

    pub(super) fn rebind_equipment(
        &self,
        scene: &mut Scene,
        wearer: NodeHandle,
        camera: NodeHandle,
        published: &PublishedModel,
        clock: SharedSceneClock,
    ) -> Result<()> {
        let Some(body) = self.models.get(&published_key(published)) else {
            return Ok(());
        };
        let old: BTreeMap<_, _> = self
            .state
            .lock()
            .hosts
            .iter()
            .filter_map(|(&root, h)| {
                let e = h.equipment.as_ref().filter(|e| e.wearer == wearer)?;
                Some((e.identity.clone(), root))
            })
            .collect();
        let mut names = HashMap::new();
        let mut pending = vec![wearer];
        while let Some(node) = pending.pop() {
            if let Some(n) = scene.node(node) {
                pending.extend_from_slice(n.children());
            }
            if let Some(name) = scene.name(node) {
                names.insert(name.to_owned(), node);
            }
        }
        let mut kept = BTreeSet::new();
        let binding = crate::runtime::source_equipment::binding(scene, wearer);
        for (index, row) in published.equipment_attachments.iter().enumerate() {
            let Some(template) = body
                .equipment
                .iter()
                .find(|t| identity(&t.row) == identity(row))
            else {
                continue;
            };
            let bone = row["bone"]
                .as_u64()
                .context("equipment body attachment missing")? as usize;
            let frame = if row["palette_anchor"].is_u64() {
                format!("wow_attachment_root_{index}")
            } else {
                format!("m2_bone_{bone}")
            };
            let Some(&parent) = names.get(&frame) else {
                continue;
            };
            let raw: [f32; 3] = serde_json::from_value(row["source_offset"].clone())?;
            let offset = if row["palette_anchor"].is_u64() {
                Vec3::ZERO
            } else {
                menilla_assets::wow_to_myth(raw)
                    - published
                        .source_bone_pivot(bone)
                        .context("equipment body pivot missing")?
            };
            let key = identity(row);
            let root = self.seat_equipment(
                scene,
                &old,
                &mut kept,
                parent,
                offset,
                template.model.clone(),
                EquipmentOwner {
                    wearer,
                    index,
                    identity: key.clone(),
                    item: true,
                    flexes: row["source_equipment_animation"]["flexes"] == true,
                    attached: true,
                    initially_visible: row["initially_visible"].as_bool().unwrap_or(true),
                    binding: binding.clone(),
                },
                camera,
                clock.clone(),
            )?;
            for (slot, offset, model) in &template.glows {
                self.seat_equipment(
                    scene,
                    &old,
                    &mut kept,
                    root,
                    *offset,
                    model.clone(),
                    EquipmentOwner {
                        wearer,
                        index,
                        identity: format!("{key}:glow:{slot}:{}", model.path),
                        item: false,
                        flexes: false,
                        attached: true,
                        initially_visible: row["initially_visible"].as_bool().unwrap_or(true),
                        binding: binding.clone(),
                    },
                    camera,
                    clock.clone(),
                )?;
            }
        }
        for root in old.values().filter(|root| !kept.contains(root)) {
            if scene.node(*root).is_some() {
                scene.remove_node(*root);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn seat_equipment(
        &self,
        scene: &mut Scene,
        old: &BTreeMap<String, NodeHandle>,
        kept: &mut BTreeSet<NodeHandle>,
        parent: NodeHandle,
        offset: Vec3,
        model: Arc<Model>,
        owner: EquipmentOwner,
        camera: NodeHandle,
        clock: SharedSceneClock,
    ) -> Result<NodeHandle> {
        let root = if let Some(&root) = old
            .get(&owner.identity)
            .filter(|&&n| scene.node(n).is_some())
        {
            if let Some(host) = self.state.lock().hosts.get_mut(&root) {
                host.equipment = Some(owner.clone());
            }
            root
        } else {
            let root = scene.create_node();
            scene.set_name(root, &format!("menilla-equipment-fx:{}", owner.identity));
            let mut state = self.state.lock();
            state.serial = state.serial.wrapping_add(1);
            let serial = state.serial;
            let policy = state
                .hosts
                .get(&owner.wearer)
                .map_or_else(EffectPolicy::default, |h| h.policy);
            let ride = state.hosts.get(&owner.wearer).and_then(|h| h.ride);
            state.hosts.insert(
                root,
                Host {
                    serial,
                    world: Mat4::IDENTITY,
                    bones: Vec::new(),
                    playing: None,
                    kind: if owner.item {
                        OwnerKind::Equipment
                    } else {
                        OwnerKind::Model
                    },
                    age: 0.,
                    visible: false,
                    policy,
                    pools: model.emitters.iter().map(|_| Pool::default()).collect(),
                    trails: model.ribbons.iter().map(|_| Trail::default()).collect(),
                    rng: vec![(serial as u32).wrapping_mul(0x9e3779b9) | 1; model.emitters.len()],
                    births: 0,
                    dropped: 0,
                    ride,
                    model,
                    equipment: Some(owner),
                    palette: Vec::new(),
                },
            );
            drop(state);
            let mut metadata = BehaviorMetadata::new(format!("menilla-model-effects-{root:?}"));
            metadata.owner = BehaviorOwner::Node(root);
            metadata.phase = BehaviorPhase::AfterAnimation;
            scene.add_behavior(
                metadata,
                OwnerEffects {
                    state: self.state.clone(),
                    root,
                    camera,
                    joints: HashMap::new(),
                    last_clock: clock.get(),
                    clock,
                },
            )?;
            root
        };
        scene.attach(root, parent);
        scene
            .edit_node(root)
            .set_position_vec(offset)
            .set_rotation(Quat::IDENTITY)
            .set_scale(1.);
        kept.insert(root);
        Ok(root)
    }
}

pub(super) fn sample(host: &mut Host, eye: Vec3, target: Vec3) {
    let Some(source) = &host.model.source else {
        return;
    };
    let supplied = host
        .equipment
        .as_ref()
        .filter(|e| e.item)
        .and_then(|e| e.binding.as_ref()?.sequence(e.index));
    let sequence = supplied.map(|s| s.0).or(host.model.idle);
    let clip = sequence.and_then(|i| source.animations.iter().find(|c| c.seq_index == i));
    let time = supplied.map_or_else(
        || {
            clip.map_or(host.age, |c| {
                if c.looping && c.duration > 0. {
                    host.age % c.duration
                } else {
                    host.age.min(c.duration)
                }
            })
        },
        |s| s.1,
    );
    // Pinned emitters sample their loader-idle slot on spawn age. Only ranged flex
    // follows the prop's playing sequence/time; the emitter palette still uses its posed idle.
    let emitter_time = if host.equipment.as_ref().is_some_and(|e| e.item && !e.flexes) {
        host.age
    } else {
        time
    };
    host.playing = sequence.map(|s| (s, emitter_time));
    host.palette = pose::palette(
        &source.skeleton,
        &source.globals,
        clip,
        time,
        host.age,
        host.world,
        eye,
        target,
    );
    if source
        .skeleton
        .bones
        .iter()
        .all(|bone| bone.billboard.is_none())
    {
        if let Some(palette) = host
            .equipment
            .as_ref()
            .filter(|e| e.item)
            .and_then(|e| e.binding.as_ref()?.emitter_pose(e.index))
            .filter(|palette| palette.len() == source.skeleton.bones.len())
        {
            // Consume the same prop pose (including unkeyed-channel retention) that wrote the mesh.
            host.palette = palette;
        }
    }
    host.bones = host
        .palette
        .iter()
        .map(|&p| host.world * pose::basis() * p)
        .collect();
}

pub(super) fn enabled(host: &mut Host, serial: &mut u64) -> bool {
    let Some(owner) = host.equipment.as_mut() else {
        return true;
    };
    let enabled = owner
        .binding
        .as_ref()
        .map_or(owner.initially_visible, |binding| {
            binding.item_enabled(owner.index)
        });
    if !enabled && owner.attached {
        // No attach socket means the source prop was freed, unlike room/PVS culling.
        host.pools = host
            .model
            .emitters
            .iter()
            .map(|_| Pool::default())
            .collect();
        host.trails = host
            .model
            .ribbons
            .iter()
            .map(|_| Trail::default())
            .collect();
        host.age = 0.;
    }
    if enabled && !owner.attached {
        *serial = serial.wrapping_add(1);
        host.serial = *serial;
        host.rng.fill((*serial as u32).wrapping_mul(0x9e3779b9) | 1);
    }
    owner.attached = enabled;
    enabled
}

pub(super) fn stats(state: &State) -> Value {
    json!(state
        .hosts
        .iter()
        .filter_map(|(root, host)| {
            let owner = host.equipment.as_ref()?;
            Some(
                json!({"root":format!("{root:?}"),"wearer":format!("{:?}",owner.wearer),
            "source":host.model.path,"item":owner.item,"index":owner.index,"age":host.age,
            "visible":host.visible,"attached":owner.attached,
            "particles":host.pools.iter().map(|p|recursive::live_count(&p.shared)).sum::<usize>(),
            "ribbon_edges":host.trails.iter().map(|t|t.edges.len()).sum::<usize>()}),
            )
        })
        .collect::<Vec<_>>())
}

#[cfg(test)]
#[path = "equipment_tests.rs"]
mod tests;
