//! Pinned equipment/spawn.rs PropPose and ranged_flex.rs on Myth node lifetimes.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use super::wow_material_animation::SceneClock;
use anyhow::{ensure, Context, Result};
use benilla_formats::equipment_animation::EquipmentAnimation;
use myth::prelude::*;
use myth::resources::Input;
use myth::scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub ident: [u8; 4],
    pub body_animation: u16,
    pub remaining: Option<f32>,
}
#[derive(Clone, Debug)]
pub struct SoundMarker {
    pub index: usize,
    pub ident: [u8; 4],
    pub kit: u32,
    pub bone: u16,
    /// Authored WoW model-space point, before its actual held attachment frame.
    pub point: [f32; 3],
}
#[derive(Clone, Copy, Debug)]
struct Clock {
    sequence: usize,
    time: f32,
    speed: f32,
}
impl Clock {
    fn idle(source: &EquipmentAnimation) -> Option<Self> {
        source.idle_clip().map(|c| Self {
            sequence: c.seq_index,
            time: 0.,
            speed: 1.,
        })
    }
    fn advance(&mut self, source: &EquipmentAnimation, dt: f32) {
        let Some(c) = source.clips.iter().find(|c| c.seq_index == self.sequence) else {
            return;
        };
        self.time += dt * self.speed;
        self.time = if c.looping && c.duration > 0. {
            self.time % c.duration
        } else {
            self.time.min(c.duration)
        };
    }
    fn arm(&mut self, source: &EquipmentAnimation, marker: Marker, pending: bool) {
        let requested = match &marker.ident {
            b"$BWP" if source.owns(160) => 160,
            b"$BWR" if pending && [46, 105, 109].contains(&marker.body_animation) => 0,
            b"$BWR" if pending && [49, 106, 110].contains(&marker.body_animation) => 161,
            _ => return,
        };
        let want = if requested == 160 {
            160
        } else {
            source.resolved(requested)
        };
        let Some(c) = source.find(want) else { return };
        let speed = if want == 160 {
            let Some(left) = marker.remaining.filter(|left| *left > 0.) else {
                return;
            };
            (c.duration / left).clamp(0.05, 20.)
        } else {
            1.
        };
        *self = Self {
            sequence: c.seq_index,
            time: 0.,
            speed,
        };
    }
    fn unnock(&mut self, source: &EquipmentAnimation) {
        if source
            .clips
            .iter()
            .any(|c| c.seq_index == self.sequence && c.anim_id == 161)
        {
            return;
        }
        if let Some(c) = source.find(0) {
            *self = Self {
                sequence: c.seq_index,
                time: 0.,
                speed: 1.,
            };
        }
    }
}
struct Item {
    key: String,
    index: usize,
    source: EquipmentAnimation,
    clock: Option<Clock>,
    nodes: Vec<NodeHandle>,
    pose: super::pose::EquipmentPose,
    models: Vec<Mat4>,
    sound_cursor: Option<(usize, f32, bool)>,
    was_enabled: bool,
}
struct Prop {
    index: usize,
    virtual_hand: Option<usize>,
    display: u32,
    held_slot: Option<usize>,
    meshes: std::ops::Range<usize>,
    parent: NodeHandle,
    offset: Vec3,
    trail: Option<[Vec3; 2]>,
    anchor: Option<NodeHandle>,
    inventory_type: u8,
    sheath_type: u8,
    visible: bool,
    attachment: Option<u16>,
}
#[derive(Clone, Debug)]
pub struct EquippedProp {
    pub root: NodeHandle,
    pub display: u32,
    pub index: usize,
    pub hand: usize,
    /// Pinned WeaponTrail stores bottom/top in the actual held-prop root frame.
    pub bottom: Vec3,
    pub top: Vec3,
}
#[derive(Default)]
struct State {
    items: Vec<Item>,
    error: Option<String>,
    nocked: bool,
    unnock_pending: bool,
    last_instance: Option<u64>,
    global_time: f32,
    sounds: Vec<SoundMarker>,
    props: Vec<Prop>,
    selected: Option<[menilla_assets::appearance::virtual_items::VirtualItem; 2]>,
    visibility: Option<super::wow_material_animation::EquipmentVisibilityInputs>,
    sockets: HashMap<u16, (NodeHandle, Vec3)>,
    sheath: Option<u8>,
    material_visibility: Option<menilla_assets::EquipmentVisibility>,
    batch_nodes: HashMap<usize, NodeHandle>,
    seen_disarmed: Option<bool>,
    disarm_freeze: Option<(usize, u32, Option<u16>)>,
}
struct Equipment {
    state: Arc<Mutex<State>>,
    clock: SceneClock,
    previous: f64,
    attached: Option<f64>,
}

pub fn install(
    scene: &mut Scene,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
    clock: &SceneClock,
) -> Result<()> {
    install_inner(scene, root, model, clock, false)
}
pub fn redress(
    scene: &mut Scene,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
    clock: &SceneClock,
) -> Result<()> {
    install_inner(scene, root, model, clock, true)
}
fn install_inner(
    scene: &mut Scene,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
    clock: &SceneClock,
    replace: bool,
) -> Result<()> {
    let id = format!("source-equipment-{root:?}");
    let previous = state(scene, root);
    if !replace && previous.is_some() {
        return Ok(());
    }
    let mut names = HashMap::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let Some(v) = scene.node(n) {
            stack.extend_from_slice(v.children());
        }
        if let Some(name) = scene.name(n) {
            names.insert(name.to_owned(), n);
        }
    }
    let mut state = State::default();
    state.batch_nodes = names
        .iter()
        .filter_map(|(name, &node)| {
            Some((
                name.strip_prefix("batch_")?
                    .split('_')
                    .next()?
                    .parse()
                    .ok()?,
                node,
            ))
        })
        .collect();
    state.material_visibility = menilla_assets::equipment_visibility(scene, root);
    if let Ok(points) = serde_json::from_value::<Vec<benilla_formats::M2Attachment>>(
        model.metadata["source_sheath"]["attachments"].clone(),
    ) {
        for point in points {
            if let (Some(&node), Some(bone)) = (
                names.get(&format!("m2_bone_{}", point.bone)),
                model.bones.get(usize::from(point.bone)),
            ) {
                let pivot = bone.inverse_bind.inverse().transform_point3(Vec3::ZERO);
                state.sockets.insert(
                    point.id,
                    (node, menilla_assets::wow_to_myth(point.position) - pivot),
                );
            }
        }
    }
    for (index, row) in model.metadata["appearance"]["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        // Animation/emitter-only props do not require body-held attachment
        // metadata. Only declared held/virtual slots need world blade/gate data.
        if row["held_slot"].as_u64().is_some() || row.get("virtual_item").is_some() {
            let bone = row["bone"]
                .as_u64()
                .context("item attachment bone missing")? as usize;
            let parent = *names
                .get(&format!("m2_bone_{bone}"))
                .context("item attachment node missing")?;
            let pivot = model
                .bones
                .get(bone)
                .context("item attachment bind missing")?
                .inverse_bind
                .inverse()
                .transform_point3(Vec3::ZERO);
            let offset: [f32; 3] = serde_json::from_value(row["source_offset"].clone())?;
            let raw_markers: Vec<benilla_formats::EventMarker> = serde_json::from_value(
                row.get("source_event_markers")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            )?;
            let marker = |ident| {
                raw_markers
                    .iter()
                    .find(|marker| marker.ident == ident)
                    .map(|marker| menilla_assets::wow_to_myth(marker.position))
            };
            let trail = marker(*b"$WTB")
                .zip(marker(*b"$WTT"))
                .map(|(bottom, top)| [bottom, top]);
            let start = row["mesh_start"]
                .as_u64()
                .context("item mesh start missing")? as usize;
            let count = row["mesh_count"]
                .as_u64()
                .context("item mesh count missing")? as usize;
            state.props.push(Prop {
                index,
                virtual_hand: row
                    .get("virtual_item")
                    .and_then(|_| row["held_slot"].as_u64())
                    .map(|v| v as usize),
                display: row["display_id"].as_u64().unwrap_or(0) as u32,
                held_slot: row["held_slot"].as_u64().map(|v| v as usize),
                meshes: start..start + count,
                parent,
                offset: menilla_assets::wow_to_myth(offset) - pivot,
                trail,
                anchor: row["palette_anchor"]
                    .as_u64()
                    .and_then(|_| names.get(&format!("wow_attachment_root_{index}")).copied()),
                inventory_type: row["held_item_facts"]["inventory_type"]
                    .as_u64()
                    .unwrap_or(0) as u8,
                sheath_type: row["held_item_facts"]["sheath"].as_u64().unwrap_or(0) as u8,
                visible: row["initially_visible"].as_bool().unwrap_or(true),
                attachment: row["attachment"].as_u64().map(|v| v as u16),
            });
        }
        let source: EquipmentAnimation =
            serde_json::from_value(row["source_equipment_animation"].clone())
                .with_context(|| format!("item {index} source prop data missing"))?;
        ensure!(
            source.version == 1,
            "unsupported equipment animation version {}",
            source.version
        );
        let has_sounds = source.clips.iter().any(|clip| {
            clip.events
                .iter()
                .any(|event| benilla_formats::doodad_animation::sound_event(event.ident))
        });
        if !source.flexes && !source.poses_emitters && !has_sounds {
            continue;
        }
        let nodes = if source.flexes {
            let start = row["palette_bone_start"]
                .as_u64()
                .context("flexing item palette missing")? as usize;
            (start..start + source.skeleton.bones.len())
                .map(|i| {
                    names
                        .get(&format!("m2_bone_{i}"))
                        .copied()
                        .context("flexing item bone missing")
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![]
        };
        state.items.push(Item {
            key: format!(
                "{}:{}:{}:{}",
                row["held_slot"],
                row["display_id"],
                row["side"],
                row["source_m2"].as_str().unwrap_or("").to_ascii_lowercase()
            ),
            index,
            clock: Clock::idle(&source),
            source,
            nodes,
            pose: Default::default(),
            models: vec![],
            sound_cursor: None,
            was_enabled: row.get("virtual_item").is_none(),
        });
    }
    if let Some(previous) = previous {
        let mut old = previous.lock().expect("equipment state poisoned");
        state.nocked = old.nocked;
        state.unnock_pending = old.unnock_pending;
        state.last_instance = old.last_instance;
        state.global_time = old.global_time;
        state.selected = old.selected;
        state.sheath = old.sheath;
        state.seen_disarmed = old.seen_disarmed;
        state.disarm_freeze = old.disarm_freeze;
        for item in &mut state.items {
            if let Some(before) = old.items.iter_mut().find(|before| before.key == item.key) {
                item.clock = before.clock;
                item.pose = std::mem::take(&mut before.pose);
                item.models = std::mem::take(&mut before.models);
                item.sound_cursor = before.sound_cursor;
                item.was_enabled = before.was_enabled;
            }
        }
        *old = state;
        return Ok(());
    }
    if state.items.is_empty() && state.props.is_empty() {
        return Ok(());
    }
    let mut metadata = BehaviorMetadata::new(id);
    metadata.owner = BehaviorOwner::Node(root);
    metadata.phase = BehaviorPhase::AfterAnimation;
    scene.add_behavior(
        metadata,
        Equipment {
            state: Arc::new(Mutex::new(state)),
            clock: clock.clone(),
            previous: clock.now(),
            attached: None,
        },
    )?;
    Ok(())
}
fn state(scene: &Scene, root: NodeHandle) -> Option<Arc<Mutex<State>>> {
    let id = format!("source-equipment-{root:?}");
    scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Equipment>())
        .map(|b| b.state.clone())
}
#[derive(Clone)]
pub struct EquipmentHandle {
    root: NodeHandle,
    state: Arc<Mutex<State>>,
}

/// Placement of held props when a character pane duplicates this particular dressed body.
/// Socket ids survive the copy into a different scene. World node handles do not.
#[cfg(any(feature = "ui", test))]
#[derive(Clone)]
pub struct PaneEquipment {
    sockets: Vec<Option<u16>>,
    selected: Option<[menilla_assets::appearance::virtual_items::VirtualItem; 2]>,
}

pub fn binding(scene: &Scene, root: NodeHandle) -> Option<EquipmentHandle> {
    Some(EquipmentHandle {
        root,
        state: state(scene, root)?,
    })
}
fn enabled(state: &State, index: usize) -> bool {
    let Some(prop) = state.props.iter().find(|prop| prop.index == index) else {
        return true;
    };
    prop.visible
        && prop.virtual_hand.is_none_or(|hand| {
            state
                .selected
                .is_some_and(|items| items[hand].display == prop.display)
        })
}
pub fn item_enabled(scene: &Scene, root: NodeHandle, index: usize) -> bool {
    state(scene, root)
        .is_none_or(|state| enabled(&state.lock().expect("equipment state poisoned"), index))
}
impl EquipmentHandle {
    /// Cached consumers can read a prop during another SceneLogic callback;
    /// the scheduler's active behavior batch is deliberately not introspectable.
    pub fn item_enabled(&self, index: usize) -> bool {
        enabled(&self.state.lock().expect("equipment state poisoned"), index)
    }
    pub fn sequence(&self, index: usize) -> Option<(usize, f32)> {
        self.state
            .lock()
            .ok()?
            .items
            .iter()
            .find(|item| item.index == index)?
            .clock
            .map(|clock| (clock.sequence, clock.time))
    }
    pub fn emitter_pose(&self, index: usize) -> Option<Vec<Mat4>> {
        let state = self.state.lock().ok()?;
        let item = state.items.iter().find(|item| item.index == index)?;
        Some(
            item.models
                .iter()
                .zip(&item.source.skeleton.bones)
                .map(|(model, bone)| *model * Mat4::from_translation(-Vec3::from(bone.pivot)))
                .collect(),
        )
    }
    pub fn disarm_placement(&self) -> menilla_assets::source_creature_animation::DisarmPlacement {
        let state = self.state.lock().expect("equipment state poisoned");
        menilla_assets::source_creature_animation::DisarmPlacement {
            seen: state.seen_disarmed,
            frozen: state.disarm_freeze,
        }
    }
    pub fn restore_disarm_placement(
        &self,
        placement: menilla_assets::source_creature_animation::DisarmPlacement,
    ) {
        let mut state = self.state.lock().expect("equipment state poisoned");
        state.seen_disarmed = placement.seen;
        state.disarm_freeze = placement.frozen;
    }
    pub fn hand_grip(&self) -> [bool; 2] {
        let state = self.state.lock().expect("equipment state poisoned");
        [1, 2].map(|socket| {
            state
                .props
                .iter()
                .any(|prop| enabled(&state, prop.index) && prop.attachment == Some(socket))
        })
    }
    #[cfg(any(feature = "ui", test))]
    pub(crate) fn pane_copy(&self) -> PaneEquipment {
        let state = self.state.lock().expect("equipment state poisoned");
        PaneEquipment {
            sockets: state.props.iter()
                .map(|prop| if prop.visible { prop.attachment } else { None })
                .collect(),
            selected: state.selected,
        }
    }

    /// Apply once to a copy instantiated from the same decoded appearance.
    #[cfg(any(feature = "ui", test))]
    pub(crate) fn apply_pane_copy(&self, scene: &mut Scene, copy: &PaneEquipment) {
        let mut state = self.state.lock().expect("equipment state poisoned");
        state.selected = copy.selected;
        let State { sockets, props, .. } = &mut *state;
        for (prop, &socket) in props.iter_mut().zip(&copy.sockets) {
            let frame = socket.and_then(|at| sockets.get(&at).copied());
            // Older publications may have only the initial joint and offset.
            let frame = frame.or_else(|| {
                (socket.is_some() && prop.attachment == socket).then_some((prop.parent, prop.offset))
            });
            Self::place_prop(scene, prop, socket, frame);
        }
        self.publish_visibility(scene, &mut state);
    }

    fn place_prop(
        scene: &mut Scene,
        prop: &mut Prop,
        socket: Option<u16>,
        frame: Option<(NodeHandle, Vec3)>,
    ) {
        prop.visible = frame.is_some();
        prop.attachment = socket;
        if let Some((parent, offset)) = frame {
            prop.parent = parent;
            prop.offset = offset;
            if let Some(anchor) = prop.anchor {
                if scene.node(anchor).is_some_and(|node| node.parent() != Some(parent)) {
                    scene.attach(anchor, parent);
                }
                scene.edit_node(anchor).set_position_vec(offset);
            }
        }
    }
    /// Pinned held-slot placement moves only the prop carrier. Geometry, its
    /// emitter pools, animation clock and body atlas retain their identities.
    pub fn set_sheath(
        &self,
        scene: &mut Scene,
        cur: u8,
        visual: Option<menilla_assets::source_creature_animation::VisualSheath>,
        w: &menilla_assets::source_creature_animation::Wielded,
    ) {
        let mut state = self.state.lock().expect("equipment state poisoned");
        if state.sheath == Some(2) && cur != 2 {
            state.unnock_pending = true;
            state.nocked = false;
        }
        state.sheath = Some(cur);
        let hidden = if w.disarmed {
            if w.main.is_some_and(|(class, _)| class == 2) {
                Some(0)
            } else if w.off.is_some_and(|(class, _)| class == 2) {
                Some(1)
            } else {
                None
            }
        } else {
            None
        };
        let disarm_edge = hidden.is_some() && state.seen_disarmed == Some(false);
        if hidden.is_none() {
            state.disarm_freeze = None;
        }
        if w.main.is_some() || w.off.is_some() || w.ranged.is_some() || w.disarmed {
            state.seen_disarmed = Some(w.disarmed);
        }
        for index in 0..state.props.len() {
            let prop = &state.props[index];
            let Some(slot) = prop.held_slot else {
                continue;
            };
            let placing = visual.map_or(cur, |v| v.for_slot(slot, u32::from(prop.inventory_type)));
            let live = menilla_assets::appearance::equipment::held_item_attachment(
                slot,
                u32::from(prop.inventory_type),
                prop.sheath_type,
                placing,
            );
            let display = prop.display;
            // 0x5ff580 removes a drawn weapon, retaining a stowed attachment
            // across later sheath changes. A unit first seen disarmed has none.
            let socket = if hidden == Some(slot) {
                if disarm_edge {
                    let kept = live.filter(|at| !matches!(*at, 1 | 2));
                    state.disarm_freeze = Some((slot, display, kept));
                    kept
                } else {
                    state
                        .disarm_freeze
                        .filter(|(hand, id, _)| *hand == slot && *id == display)
                        .and_then(|(_, _, at)| at)
                }
            } else {
                live
            };
            let frame = socket.and_then(|socket| state.sockets.get(&socket).copied());
            Self::place_prop(scene, &mut state.props[index], socket, frame);
        }
        self.publish_visibility(scene, &mut state);
    }

    fn publish_visibility(&self, scene: &Scene, state: &mut State) {
        if state.visibility.is_none() && state.material_visibility.is_none() {
            state.visibility =
                super::wow_material_animation::equipment_visibility_inputs(scene, self.root);
        }
        let gates = state
            .props
            .iter()
            .flat_map(|prop| {
                let visible = enabled(state, prop.index);
                prop.meshes.clone().map(move |mesh| (mesh, visible))
            })
            .collect();
        if let Some(visibility) = &state.visibility {
            visibility.publish(gates);
        }
        if let Some(visibility) = &state.material_visibility {
            visibility.publish(state.props.iter().flat_map(|prop| {
                let visible = enabled(state, prop.index);
                prop.meshes
                    .clone()
                    .filter_map(|mesh| {
                        state
                            .batch_nodes
                            .get(&mesh)
                            .copied()
                            .map(|node| (node, visible))
                    })
                    .collect::<Vec<_>>()
            }));
        }
    }
    /// Changes only declared held-display gates. Source classes are optional
    /// facts; missing class/subclass is never reconstructed from a display id.
    pub fn set_virtual_items(
        &self,
        scene: &Scene,
        items: [menilla_assets::appearance::virtual_items::VirtualItem; 2],
    ) -> menilla_assets::source_creature_animation::Wielded {
        let mut state = self.state.lock().expect("equipment state poisoned");
        if state.selected != Some(items) || state.visibility.is_none() {
            state.selected = Some(items);
            if state.visibility.is_none() {
                state.visibility =
                    super::wow_material_animation::equipment_visibility_inputs(scene, self.root);
            }
            let gates = state
                .props
                .iter()
                .filter(|prop| prop.virtual_hand.is_some())
                .flat_map(|prop| {
                    let visible = enabled(&state, prop.index);
                    prop.meshes.clone().map(move |mesh| (mesh, visible))
                })
                .collect();
            if let Some(visibility) = &state.visibility {
                visibility.publish(gates);
            }
        }
        let mut wielded = menilla_assets::source_creature_animation::Wielded::default();
        wielded.main = items[0]
            .class
            .zip(items[0].subclass)
            .filter(|_| items[0].display != 0);
        wielded.off = items[1]
            .class
            .zip(items[1].subclass)
            .filter(|_| items[1].display != 0);
        wielded
    }
    pub fn trail_points(&self, scene: &Scene) -> Vec<EquippedProp> {
        let state = self.state.lock().expect("equipment state poisoned");
        state
            .props
            .iter()
            .filter_map(|prop| {
                if !enabled(&state, prop.index) {
                    return None;
                }
                let hand = prop.held_slot.filter(|hand| *hand <= 1)?;
                let [bottom, top] = prop.trail?;
                let world = super::source_visibility::live_world(scene, prop.parent)?;
                Some(EquippedProp {
                    root: self.root,
                    display: prop.display,
                    index: prop.index,
                    hand,
                    bottom: world.transform_point3(prop.offset + bottom),
                    top: world.transform_point3(prop.offset + top),
                })
            })
            .collect()
    }
}
pub fn sequence(scene: &Scene, root: NodeHandle, index: usize) -> Option<(usize, f32)> {
    state(scene, root)?
        .lock()
        .ok()?
        .items
        .iter()
        .find(|i| i.index == index)?
        .clock
        .map(|c| (c.sequence, c.time))
}
/// Raw model-space posed joints with each authored inverse pivot once. Caller
/// composes the actual live attachment root and source coordinate basis.
pub fn emitter_pose(scene: &Scene, root: NodeHandle, index: usize) -> Option<Vec<Mat4>> {
    let state = state(scene, root)?;
    let state = state.lock().ok()?;
    let item = state.items.iter().find(|i| i.index == index)?;
    Some(
        item.models
            .iter()
            .zip(&item.source.skeleton.bones)
            .map(|(m, b)| *m * Mat4::from_translation(-Vec3::from(b.pivot)))
            .collect(),
    )
}
pub fn drain_sounds(scene: &Scene, root: NodeHandle) -> Vec<SoundMarker> {
    state(scene, root).map_or_else(Vec::new, |state| {
        let mut state = state.lock().expect("equipment state poisoned");
        std::mem::take(&mut state.sounds)
            .into_iter()
            .filter(|event| enabled(&state, event.index))
            .collect()
    })
}
pub fn sound_owner_indices(scene: &Scene, root: NodeHandle) -> Vec<usize> {
    state(scene, root).map_or_else(Vec::new, |state| {
        let state = state.lock().expect("equipment state poisoned");
        state
            .items
            .iter()
            .filter(|item| enabled(&state, item.index))
            .map(|item| item.index)
            .collect()
    })
}

/// Cold SoundEntries referenced by a model and its existing equipment event
/// bank. This reads the transported records without decoding curves again.
pub fn model_sound_kit_ids(model: &menilla_assets::DecodedModel) -> Vec<u32> {
    let mut kits = std::collections::BTreeSet::new();
    if let Some(rig) = &model.source_rig {
        for event in rig.animations.iter().flat_map(|clip| &clip.events) {
            if benilla_formats::doodad_animation::sound_event(event.ident) && event.data != 0 {
                kits.insert(event.data);
            }
        }
    } else {
        for event in model.clips.iter().flat_map(|clip| &clip.events) {
            if benilla_formats::doodad_animation::sound_event(event.ident) && event.data != 0 {
                kits.insert(event.data);
            }
        }
    }
    for item in model.metadata["appearance"]["attachments"]
        .as_array()
        .into_iter()
        .flatten()
    {
        for clip in item["source_equipment_animation"]["clips"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for event in clip["events"].as_array().into_iter().flatten() {
                let ident: Option<[u8; 4]> = (|| {
                    Some([
                        event["ident"][0].as_u64()?.try_into().ok()?,
                        event["ident"][1].as_u64()?.try_into().ok()?,
                        event["ident"][2].as_u64()?.try_into().ok()?,
                        event["ident"][3].as_u64()?.try_into().ok()?,
                    ])
                })();
                if ident.is_some_and(benilla_formats::doodad_animation::sound_event) {
                    if let Some(kit) = event["data"]
                        .as_u64()
                        .and_then(|id| u32::try_from(id).ok())
                        .filter(|id| *id != 0)
                    {
                        kits.insert(kit);
                    }
                }
            }
        }
    }
    kits.into_iter().collect()
}
/// The source flex pass runs before pending missiles drain. Only this real queue
/// result opens BWR; receiving a Cast event alone never does.
pub fn markers(
    scene: &mut Scene,
    root: NodeHandle,
    instance: u64,
    events: &[Marker],
    pending: bool,
    ended: bool,
) {
    let Some(state) = state(scene, root) else {
        return;
    };
    let mut state = state.lock().expect("equipment state poisoned");
    let reset = state.nocked && (ended || state.last_instance.is_some_and(|v| v != instance));
    if reset {
        for item in &mut state.items {
            if item.source.flexes {
                if let Some(c) = &mut item.clock {
                    let before = (c.sequence, c.time, c.speed);
                    c.unnock(&item.source);
                    if before != (c.sequence, c.time, c.speed) {
                        item.sound_cursor = None;
                    }
                }
            }
        }
        state.nocked = false;
    }
    for &event in events {
        for item in &mut state.items {
            if item.source.flexes {
                if let Some(c) = &mut item.clock {
                    let before = (c.sequence, c.time, c.speed);
                    c.arm(&item.source, event, pending);
                    if before != (c.sequence, c.time, c.speed) {
                        item.sound_cursor = None;
                    }
                }
            }
        }
        if event.ident == *b"$BWP" {
            state.nocked = true;
        }
        if event.ident == *b"$BWR" {
            state.unnock_pending |= state.nocked;
            state.nocked = false;
        }
    }
    state.last_instance = Some(instance);
    if let Err(e) = write(&mut state, scene) {
        state.error = Some(e.to_string())
    }
}
fn write(state: &mut State, scene: &mut Scene) -> Result<()> {
    let basis = Mat4::from_cols(
        Vec3::NEG_Z.extend(0.),
        Vec3::NEG_X.extend(0.),
        Vec3::Y.extend(0.),
        Vec3::ZERO.extend(1.),
    );
    let disabled: Vec<_> = state
        .items
        .iter()
        .filter(|item| !enabled(state, item.index))
        .map(|item| item.index)
        .collect();
    for item in &mut state.items {
        if disabled.contains(&item.index) {
            continue;
        }
        let Some(clock) = item.clock else { continue };
        let Some(clip) = item
            .source
            .clips
            .iter()
            .find(|c| c.seq_index == clock.sequence)
        else {
            continue;
        };
        let models = item.pose.sample(
            &item.source.skeleton,
            &item.source.globals,
            clip,
            clock.time,
            state.global_time,
        )?;
        for (i, &node) in item.nodes.iter().enumerate() {
            let parent = item.source.skeleton.bones[i].parent;
            let local = if parent >= 0 {
                models[parent as usize].inverse() * models[i]
            } else {
                models[i]
            };
            let matrix = basis * local * basis.inverse();
            let (scale, rotation, position) = matrix.to_scale_rotation_translation();
            scene.edit_node_transform(node, |t| {
                t.position = position;
                t.rotation = rotation;
                t.scale = scale;
            });
            scene.set_node_local_affine_override(node, Some(Affine3A::from_mat4(matrix)));
        }
        item.models = models;
    }
    Ok(())
}
impl SceneLogic for Equipment {
    fn update(&mut self, scene: &mut Scene, _: &Input, _dt: f32) {
        let now = self.clock.now();
        let dt = (now - self.previous).max(0.) as f32;
        self.previous = now;
        let mut state = self.state.lock().expect("equipment state poisoned");
        // RemovedComponents<NockLatch> is observed on the following source
        // update, after the BWR arm. A completed 161 still suppresses this reset.
        if state.unnock_pending {
            for item in &mut state.items {
                if item.source.flexes {
                    if let Some(c) = &mut item.clock {
                        let before = (c.sequence, c.time, c.speed);
                        c.unnock(&item.source);
                        if before != (c.sequence, c.time, c.speed) {
                            item.sound_cursor = None;
                        }
                    }
                }
            }
            state.unnock_pending = false;
        }
        state.global_time = (now - *self.attached.get_or_insert(now)) as f32;
        let disabled: Vec<_> = state
            .items
            .iter()
            .filter(|item| !enabled(&state, item.index))
            .map(|item| item.index)
            .collect();
        for item in &mut state.items {
            if disabled.contains(&item.index) {
                item.clock = Clock::idle(&item.source);
                item.sound_cursor = None;
                item.was_enabled = false;
                continue;
            }
            if !item.was_enabled {
                item.was_enabled = true;
                continue;
            }
            if let Some(c) = &mut item.clock {
                c.advance(&item.source, dt);
            }
        }
        if let Err(e) = write(&mut state, scene) {
            state.error = Some(e.to_string())
        }
        let mut sounds = Vec::new();
        for item in &mut state.items {
            if disabled.contains(&item.index) {
                continue;
            }
            let Some(clock) = item.clock else {
                continue;
            };
            let previous = item
                .sound_cursor
                .filter(|cursor| cursor.0 == clock.sequence);
            item.sound_cursor = Some((clock.sequence, clock.time, previous.is_none()));
            let Some((_, last, armed)) = previous else {
                continue;
            };
            let Some(clip) = item
                .source
                .clips
                .iter()
                .find(|clip| clip.seq_index == clock.sequence)
            else {
                continue;
            };
            let previous = if armed && last <= 0.25 { -1. } else { last };
            if clock.time == previous {
                continue;
            }
            // Same source fresh-arm/head and wrap intervals as body/doodad
            // events, sampled on this prop's existing Clock (never another timer).
            let mut scan = |lo, hi| {
                sounds.extend(
                    clip.events
                        .iter()
                        .filter(|event| {
                            event.time > lo
                                && event.time <= hi
                                && benilla_formats::doodad_animation::sound_event(event.ident)
                        })
                        .map(|event| SoundMarker {
                            index: item.index,
                            ident: event.ident,
                            kit: event.data,
                            bone: event.bone,
                            point: event.position,
                        }),
                );
            };
            if clock.time >= previous {
                scan(previous, clock.time);
            } else {
                scan(previous, clip.duration + 1.);
                scan(-1., clock.time);
            }
        }
        state.sounds.extend(sounds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_pinned_flex_fixture_matches_all_source_decisions() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/equipment_animation/source-flex.json"
        )))
        .unwrap();
        assert_eq!(fixture["cases"].as_array().unwrap().len(), 1080);
        for row in fixture["cases"].as_array().unwrap() {
            let kind = row["model"].as_u64().unwrap();
            let mut s = source(kind == 1);
            if kind == 2 {
                s.clips.retain(|c| c.anim_id == 0);
                s.animation_lookup[160] = 0xffff;
                s.animation_lookup[161] = 0xffff;
                s.playable_lookup[160].resolved_id = 0;
                s.playable_lookup[161].resolved_id = 0;
            }
            let mut clock = Clock::idle(&s).unwrap();
            clock.time = 0.123;
            clock.arm(
                &s,
                Marker {
                    ident: row["tag"].as_str().unwrap().as_bytes().try_into().unwrap(),
                    body_animation: row["body"].as_u64().unwrap() as u16,
                    remaining: row["remaining_bits"]
                        .as_u64()
                        .map(|v| f32::from_bits(v as u32)),
                },
                row["pending"].as_bool().unwrap(),
            );
            if let Some(id) = row["arm"].as_u64() {
                assert_eq!(clock.time, 0., "{row}");
                assert_eq!(
                    s.clips
                        .iter()
                        .find(|c| c.seq_index == clock.sequence)
                        .unwrap()
                        .anim_id,
                    u16::try_from(id).unwrap(),
                    "{row}"
                );
                assert_eq!(
                    clock.speed.to_bits(),
                    row["speed_bits"].as_u64().unwrap() as u32,
                    "{row}"
                );
            } else {
                assert_eq!(clock.time, 0.123, "{row}");
            }
        }
    }
    #[test]
    fn resting_mesh_keeps_bind_while_own_emitter_anchor_poses_and_pauses() {
        let mut source = source(false);
        source.flexes = false;
        source.skeleton.bones.push(benilla_formats::SkeletonBone {
            parent: -1,
            pivot: [0.; 3],
            key_bone: -1,
            billboard: None,
            parent_arm: None,
        });
        source.clips[0].duration = 1.;
        source.clips[0].looping = true;
        source.clips[0].bones.push(benilla_formats::BoneKeys {
            bone: 0,
            translation: vec![(0., [0.; 3]), (1., [1., 0., 0.])],
            rotation: vec![],
            scale: vec![],
        });
        let mut model = menilla_assets::DecodedModel::static_mesh(
            "source-item",
            vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
            vec![[0., 0., 1.]; 3],
            vec![[0.; 2]; 3],
            vec![0, 1, 2],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        model.metadata["appearance"] =
            serde_json::json!({"attachments":[{"source_equipment_animation":source}]});
        let original = model.meshes[0].positions.clone();
        let mut scene = Scene::new();
        let root = scene.create_node();
        let clock = SceneClock::default();
        install(&mut scene, root, &model, &clock).unwrap();
        clock.advance(0.25);
        scene.update(&Default::default(), 0.25);
        assert_eq!(emitter_pose(&scene, root, 0).unwrap()[0].w_axis.x, 0.25);
        clock.advance(0.25);
        scene.update(&Default::default(), 0.25);
        assert_eq!(emitter_pose(&scene, root, 0).unwrap()[0].w_axis.x, 0.5);
        scene.update(&Default::default(), 10.);
        assert_eq!(
            emitter_pose(&scene, root, 0).unwrap()[0].w_axis.x,
            0.5,
            "paused scene clock never ages props"
        );
        assert_eq!(
            model.meshes[0].positions, original,
            "emitter pose must not bake into ordinary item geometry"
        );
        scene.remove_node(root);
        scene.update(&Default::default(), 0.1);
        assert!(sequence(&scene, root, 0).is_none());
    }
    fn source(gun: bool) -> EquipmentAnimation {
        let clips = if gun {
            vec![(0, 0.333, true), (161, 2., false)]
        } else {
            vec![(0, 0.033, false), (160, 1., false), (161, 0.166, false)]
        };
        let clips = clips
            .into_iter()
            .enumerate()
            .map(
                |(i, (id, duration, looping))| benilla_formats::ModelAnimation {
                    anim_id: id,
                    seq_index: i,
                    start_ms: 0,
                    end_ms: (duration * 1000.) as u32,
                    duration,
                    looping,
                    move_speed: 0.,
                    blend_time: 0.,
                    bounds_center: [0.; 3],
                    bounds_radius: 0.,
                    bounds_min: [0.; 3],
                    bounds_max: [0.; 3],
                    frequency: 0,
                    variation_next: None,
                    min_replay: 0,
                    max_replay: 0,
                    bones: vec![],
                    events: vec![],
                },
            )
            .collect::<Vec<_>>();
        let mut lookup = vec![0xffff; 162];
        let mut playable = vec![
            benilla_formats::PlayableAnim {
                resolved_id: 0,
                dir_flags: 0
            };
            162
        ];
        for c in &clips {
            lookup[c.anim_id as usize] = c.seq_index as u16;
            playable[c.anim_id as usize].resolved_id = c.anim_id;
        }
        EquipmentAnimation {
            version: 1,
            skeleton: Default::default(),
            globals: vec![],
            clips,
            animation_lookup: lookup,
            playable_lookup: playable,
            ranged_slot: true,
            flexes: true,
            poses_emitters: true,
        }
    }
    #[test]
    fn source_body_family_and_real_pending_queue_gate_the_prop_arm() {
        for (gun, body, want) in [
            (true, 49, 161),
            (true, 106, 161),
            (true, 110, 161),
            (false, 46, 0),
            (false, 105, 0),
            (false, 109, 0),
        ] {
            let s = source(gun);
            let mut c = Clock::idle(&s).unwrap();
            c.time = 0.02;
            c.arm(
                &s,
                Marker {
                    ident: *b"$BWR",
                    body_animation: body,
                    remaining: Some(0.),
                },
                false,
            );
            assert_eq!(c.time, 0.02, "empty pending queue must not rearm");
            c.arm(
                &s,
                Marker {
                    ident: *b"$BWR",
                    body_animation: body,
                    remaining: Some(0.),
                },
                true,
            );
            assert_eq!(s.clips[c.sequence].anim_id, want);
            assert_eq!(c.time, 0.);
            c.unnock(&s);
            assert_eq!(
                s.clips[c.sequence].anim_id, want,
                "release 161 survives un-nock"
            );
        }
        let s = source(true);
        let mut c = Clock::idle(&s).unwrap();
        c.time = 0.1;
        c.arm(
            &s,
            Marker {
                ident: *b"$BWR",
                body_animation: 107,
                remaining: Some(1.),
            },
            true,
        );
        assert_eq!(c.time, 0.1, "thrown/wand never arm a prop");
    }
    #[test]
    fn pull_owns_test_rate_remaining_clamp_and_unnock_follow_source() {
        for (remaining, speed) in [(0.566, 1. / 0.566), (100., 0.05), (0.001, 20.)] {
            let s = source(false);
            let mut c = Clock::idle(&s).unwrap();
            c.arm(
                &s,
                Marker {
                    ident: *b"$BWP",
                    body_animation: 105,
                    remaining: Some(remaining),
                },
                false,
            );
            assert_eq!(s.clips[c.sequence].anim_id, 160);
            assert_eq!(c.speed, speed);
            c.advance(&s, 100.);
            assert_eq!(c.time, 1., "clamp holds until next key");
            c.unnock(&s);
            assert_eq!(s.clips[c.sequence].anim_id, 0);
        }
        for (gun, remaining) in [(true, 0.5), (false, 0.), (false, -1.)] {
            let s = source(gun);
            let mut c = Clock::idle(&s).unwrap();
            c.time = 0.01;
            c.arm(
                &s,
                Marker {
                    ident: *b"$BWP",
                    body_animation: 105,
                    remaining: Some(remaining),
                },
                true,
            );
            assert_eq!(c.time, 0.01);
        }
    }
    #[test]
    fn loader_idle_uses_lookup_not_first_sequence_or_literal_stand() {
        let mut s = source(false);
        s.playable_lookup[0].resolved_id = 160;
        assert_eq!(Clock::idle(&s).unwrap().sequence, 1);
        s.playable_lookup[0].resolved_id = 999;
        assert_eq!(Clock::idle(&s).unwrap().sequence, 0);
        let wire = serde_json::to_vec(&s).unwrap();
        let out: EquipmentAnimation = serde_json::from_slice(&wire).unwrap();
        assert_eq!(out.animation_lookup, s.animation_lookup);
        assert_eq!(out.clips.len(), 3);
        assert!(out.flexes);
    }
}
