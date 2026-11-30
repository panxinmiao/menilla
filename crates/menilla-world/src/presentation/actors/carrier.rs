//! Transport WMO set-0 MODD children and timetable animations.
//! Pinned Benilla entities/wmo_props.rs and doodad_anim/mod.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{Context, Result};
use benilla_formats::{Chain, CollisionMesh, WmoDoodad};
use menilla_assets::{
    environment_data::{PlacementId, SourceTransform, WmoPlacement},
    material_animation::{carrier_blend_action_name, ModelAnimationKind},
    source_creature_animation::AnimRng,
    source_prop_light::PropLight,
    source_world_lights::{PreparedWmoLighting, StaticM2LightInput},
    DecodedModel, PublishedModel,
};
use myth::{
    animation::{ActionHandle, AnimationAction, AnimationMixer, LoopMode},
    prelude::*,
};
use std::{collections::BTreeMap, sync::Arc};

use crate::{effects::PreparedModelEffects, ModelEntry, WorldView};

const STAND: u16 = 0;
const ACCELERATE: u16 = 0xa2;
const CRUISE: u16 = 0xa3;
const DECELERATE: u16 = 0xa4;

pub(super) struct PreparedProp {
    index: usize,
    placement: WmoDoodad,
    source: Arc<PreparedPropModel>,
    light: Arc<PropLight>,
}

struct PreparedPropModel {
    path: String,
    model: DecodedModel,
    phase_animated: bool,
    hull: CollisionMesh,
    effects: PreparedModelEffects,
    lighting: Arc<StaticM2LightInput>,
}

impl PreparedPropModel {
    fn read(chain: &Chain, path: String) -> Result<Self> {
        let bytes = chain.read(&path)?;
        let phase_animated = benilla_formats::parse_m2_animations(&bytes)
            .iter()
            .any(|clip| matches!(clip.anim_id, ACCELERATE | CRUISE | DECELERATE));
        let model = menilla_assets::decode_model(chain, &path, &[], !phase_animated)?;
        Ok(Self {
            hull: benilla_formats::parse_m2_collision_hull(&bytes)?,
            effects: PreparedModelEffects::read(chain, &path, &model)?,
            lighting: Arc::new(StaticM2LightInput::from_m2(&bytes)?),
            path,
            model,
            phase_animated,
        })
    }
}

/// A transport has no MODF-selected additional set. Decode each set-0 M2
/// once on the actor preparation worker, then retain each original occurrence.
pub(super) fn prepare_props(
    chain: &Chain,
    wmo: &menilla_assets::scene::PreparedWmo,
) -> Vec<PreparedProp> {
    let Some(set) = wmo.root.doodad_sets().first() else {
        return vec![];
    };
    let lighting = PreparedWmoLighting::new(&wmo.environment)
        .inspect_err(|error| log::warn!("transport MODD lighting {}: {error:#}", wmo.source))
        .ok();
    // Retain the light recipe in ship-local coordinates until the first
    // publication has the actual deck pose. This is not a resident map placement.
    let local = WmoPlacement {
        id: PlacementId(0),
        model: 0,
        name_set: 0,
        transform: SourceTransform {
            translation: [0.; 3],
            rotation: Quat::IDENTITY.to_array(),
            scale: [1.; 3],
        },
    };
    let mut prepared = BTreeMap::<String, Option<Arc<PreparedPropModel>>>::new();
    wmo.root
        .doodads()
        .iter()
        .enumerate()
        .skip(set.start as usize)
        .take(set.count as usize)
        .filter_map(|(index, doodad)| {
            let path = benilla_formats::m2_file_name(&doodad.model)?;
            let source = prepared
                .entry(path.to_ascii_lowercase())
                .or_insert_with(|| {
                    PreparedPropModel::read(chain, path)
                        .inspect_err(|error| {
                            log::warn!("transport MODD {}: {error:#}", doodad.model)
                        })
                        .ok()
                        .map(Arc::new)
                })
                .as_ref()?
                .clone();
            Some(PreparedProp {
                index,
                placement: doodad.clone(),
                source,
                light: Arc::new(
                    lighting
                        .as_ref()
                        .and_then(|lighting| lighting.doodad(&local, index))
                        .map_or(PropLight::Exterior, |prop| prop.light),
                ),
            })
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Carrier {
    phase: Option<u16>,
    played: Option<u16>,
    hosts: Vec<Host>,
    props: Vec<AttachedProp>,
}

struct AttachedProp {
    index: usize,
    node: NodeHandle,
    key: String,
    path: String,
    solid: bool,
}

impl Carrier {
    pub(super) fn hulls(&self) -> impl Iterator<Item = (usize, NodeHandle, &str, &str)> {
        self.props
            .iter()
            .filter(|prop| prop.solid)
            .map(|prop| (prop.index, prop.node, prop.key.as_str(), prop.path.as_str()))
    }
}

impl super::ClientActors {
    pub(crate) fn carrier_model_keys(&self) -> impl Iterator<Item = &str> {
        self.carriers
            .values()
            .flat_map(|carrier| carrier.props.iter().map(|prop| prop.key.as_str()))
    }
}

#[derive(Clone, Copy)]
struct Clip {
    id: u16,
    base: ActionHandle,
    twin: ActionHandle,
    duration: f32,
    blend: f32,
    frequency: u16,
    replay: (u32, u32),
}

#[derive(Clone, Copy)]
struct Arm {
    clip: Clip,
    action: ActionHandle,
    until: f32,
}

#[derive(Clone, Copy)]
struct Fade {
    action: ActionHandle,
    until: f32,
    span: f32,
}

impl Fade {
    fn weight(self, now: f32) -> f32 {
        let t = ((self.until - now) / self.span).clamp(0., 1.);
        (3. - 2. * t) * t * t
    }
}

struct Host {
    node: NodeHandle,
    clips: Vec<Clip>,
    active: Option<Arm>,
    fade: Option<Fade>,
    // Mesh/runtime ownership follows the actual child. Residency can evict the
    // source lookup while a moving or fading carrier still shares these assets.
    _lease: PublishedModel,
}

impl Host {
    fn tick(
        &mut self,
        mixer: &mut AnimationMixer,
        request: Option<u16>,
        now: f32,
        rng: &mut AnimRng,
    ) {
        let mut completed = false;
        let want = match (request, self.active) {
            (Some(id), _) => Some(id),
            (None, None) => Some(STAND),
            (None, Some(arm)) if now >= arm.until => {
                completed = true;
                match arm.clip.id {
                    ACCELERATE => Some(CRUISE),
                    DECELERATE => Some(STAND),
                    STAND | CRUISE => None,
                    other => Some(other),
                }
            }
            _ => None,
        };
        if let Some(clip) = want.and_then(|id| self.variation(id, rng)) {
            self.arm(mixer, clip, completed, now, rng);
        } else if completed {
            if let Some(arm) = &mut self.active {
                arm.until = f32::INFINITY;
            }
        }
        if let Some(fade) = self.fade {
            let weight = fade.weight(now);
            if let Some(mut control) = mixer.get_control(fade.action) {
                if weight == 0. {
                    control = control.stop();
                    self.fade = None;
                }
                control.set_weight(weight);
            }
            if let Some(control) = self.active.and_then(|arm| mixer.get_control(arm.action)) {
                control.set_weight(1. - weight);
            }
        }
    }

    fn variation(&self, id: u16, rng: &mut AnimRng) -> Option<Clip> {
        let mut clips = self.clips.iter().copied().filter(|clip| clip.id == id);
        let first = clips.next()?;
        let mut roll = i32::from(rng.draw());
        for clip in std::iter::once(first).chain(clips) {
            if roll < i32::from(clip.frequency) {
                return Some(clip);
            }
            roll -= i32::from(clip.frequency);
        }
        Some(first)
    }

    fn arm(
        &mut self,
        mixer: &mut AnimationMixer,
        clip: Clip,
        completed: bool,
        now: f32,
        rng: &mut AnimRng,
    ) {
        let outgoing = self.active.map(|arm| arm.action);
        let same = self.active.is_some_and(|arm| arm.clip.base == clip.base);
        let mut displaced = None;
        if !(same && completed) && self.fade.is_none_or(|fade| fade.weight(now) <= 0.5) {
            displaced = self.fade.take().map(|fade| fade.action);
            if let Some(action) = outgoing.filter(|_| clip.blend > 0.) {
                self.fade = Some(Fade {
                    action,
                    until: now + clip.blend,
                    span: clip.blend,
                });
            }
        }
        let blend_action = self.fade.map(|fade| fade.action);
        let action = if blend_action == Some(clip.base) {
            clip.twin
        } else {
            clip.base
        };
        for replaced in displaced.into_iter().chain(outgoing) {
            if replaced != action && blend_action != Some(replaced) {
                if let Some(control) = mixer.get_control(replaced) {
                    control.stop();
                }
            }
        }
        if let Some(control) = mixer.get_control(action) {
            control.set_loop_mode(LoopMode::Loop).play();
        }
        let repeats = rng.replay_count(clip.replay);
        self.active = Some(Arm {
            clip,
            action,
            until: now + (clip.duration * repeats as f32).max(f32::EPSILON),
        });
    }
}

impl WorldView {
    /// Latch the timetable's phase for the current loaded WMO model. A model
    /// still on the actor worker returns false, so the current phase can be
    /// projected again once it arrives. The animation runs before Engine update.
    pub fn update_client_transport_animation(
        &mut self,
        engine: &mut Engine,
        guid: u64,
        animation_id: u16,
        fresh_clock: bool,
    ) -> Result<bool> {
        let Some(root) = self
            .client_actors
            .actors
            .get(&guid)
            .and_then(|actor| actor.root)
        else {
            return Ok(false);
        };
        let Some(carrier) = self.client_actors.carriers.get_mut(&root) else {
            return Ok(false);
        };
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("client carrier scene removed")?;
        if scene.node(root).is_none() {
            return Ok(false);
        }
        if fresh_clock {
            carrier.played = None;
        }
        carrier.phase = Some(animation_id);
        Ok(true)
    }

    pub(crate) fn tick_client_carrier_animations(&mut self, engine: &mut Engine) {
        let actors = &mut self.client_actors;
        if actors.carriers.is_empty() {
            return;
        }
        let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) else {
            return;
        };
        let now = self.seconds as f32;
        let rng = &mut actors.rng;
        actors.carriers.retain(|root, carrier| {
            if scene.node(*root).is_none() {
                return false;
            }
            let request = if carrier.phase != carrier.played {
                carrier.phase
            } else {
                None
            };
            carrier.played = carrier.phase;
            for host in &mut carrier.hosts {
                if let Some(mixer) = scene.animation_mixers.get_mut(host.node) {
                    host.tick(mixer, request, now, rng);
                }
            }
            true
        });
    }

    pub(super) fn install_client_carrier(
        &mut self,
        engine: &mut Engine,
        root: NodeHandle,
        props: &[PreparedProp],
    ) {
        let mut carrier = Carrier::default();
        for prop in props {
            match self.install_client_carrier_prop(engine, root, prop) {
                Ok((prop, host)) => {
                    carrier.props.push(prop);
                    carrier.hosts.extend(host);
                }
                Err(error) => self.record_error(format!(
                    "transport MODD {}: {error:#}",
                    prop.placement.model
                )),
            }
        }
        self.client_actors.carriers.insert(root, carrier);
    }

    fn install_client_carrier_prop(
        &mut self,
        engine: &mut Engine,
        root: NodeHandle,
        prop: &PreparedProp,
    ) -> Result<(AttachedProp, Option<Host>)> {
        let prepared = &prop.source;
        let path = prepared.path.to_ascii_lowercase();
        let key = format!("transport-modd:{path}");
        if !self.models.contains_key(&key) {
            let model = menilla_assets::publish_decoded_appearance_source(
                &engine.assets,
                &key,
                &prepared.model,
                self.lights.bindings(),
            )?;
            model.set_source_origin(&engine.assets, self.origin);
            self.effects
                .register_prepared_model(&model, &prepared.effects)?;
            self.rooms
                .register_prepared_m2(&model.path, prepared.lighting.clone());
            self.models.insert(key.clone(), ModelEntry { model });
        }
        let model = self.models[&key].model.clone();
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client carrier scene removed")?;
        let (node, parts) = model.instantiate_for_runtime(scene, &engine.assets)?;
        let placed = &prop.placement;
        scene.attach(node, root);
        scene
            .edit_node(node)
            .set_position_vec(menilla_assets::wow_to_myth(placed.position))
            .set_rotation(menilla_assets::coords::wow_rotation(placed.orientation))
            .set_scale(placed.scale);
        let result = (|| {
            self.attach_runtime_with_parts(
                scene,
                &engine.assets,
                node,
                &key,
                ModelAnimationKind::PlacedDoodad,
                parts,
            )?;
            self.rooms.bind_carrier_prop(node, root, prop.light.clone());
            if !prepared.phase_animated {
                if let Some(clip) = model
                    .idle_sequence
                    .and_then(|sequence| model.clips.iter().find(|clip| clip.sequence == sequence))
                {
                    if let Some(action) = scene
                        .animation_mixers
                        .get_mut(node)
                        .and_then(|mixer| mixer.action(&clip.name))
                    {
                        action
                            .set_loop_mode(if clip.looping {
                                LoopMode::Loop
                            } else {
                                LoopMode::Once
                            })
                            .play();
                    }
                }
                return Ok(None);
            }
            let mixer = scene
                .animation_mixers
                .get_mut(node)
                .context("transport MODD has no animation mixer")?;
            let rig = prepared
                .model
                .source_rig
                .as_ref()
                .context("transport MODD is missing its source rig")?;
            let mut clips = vec![];
            for source in rig.animations.iter() {
                let Some(publication) = model.clips.iter().find(|c| c.sequence == source.seq_index)
                else {
                    continue;
                };
                let Some((base, action)) = mixer
                    .actions()
                    .find(|(_, action)| action.clip().name == publication.name)
                else {
                    continue;
                };
                let copy = AnimationAction::new(action.clip().clone());
                let twin =
                    mixer.add_action_named(carrier_blend_action_name(source.seq_index), copy);
                clips.push(Clip {
                    id: source.anim_id,
                    base,
                    twin,
                    duration: source.duration,
                    blend: source.blend_time.max(0.),
                    frequency: source.frequency,
                    replay: (source.min_replay, source.max_replay),
                });
            }
            Ok(Some(Host {
                node,
                clips,
                active: None,
                fade: None,
                _lease: model,
            }))
        })();
        let host = result.inspect_err(|_: &anyhow::Error| {
            scene.remove_node(node);
        })?;
        let solid = !prepared.hull.is_empty();
        if solid {
            self.collision_models
                .entry(path.clone())
                .or_insert_with(|| prepared.hull.clone());
        }
        Ok((
            AttachedProp {
                index: prop.index,
                node,
                key,
                path,
                solid,
            },
            host,
        ))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::presentation::actors::{
        ActorChange, ActorInput, ActorStatus, ClientPickFacts, ClientPicking,
    };
    use crate::runtime::source_picking::{PickKind, PickRay};
    use benilla_protocol::{EntityKind, ObjectFields};
    use menilla_movement::BodyShape;

    fn visible_mesh_leaves(
        scene: &Scene,
        roots: impl IntoIterator<Item = NodeHandle>,
    ) -> Vec<NodeHandle> {
        let mut remaining: Vec<_> = roots.into_iter().collect();
        let mut leaves = Vec::new();
        while let Some(root) = remaining.pop() {
            let node = scene.node(root).unwrap();
            remaining.extend_from_slice(node.children());
            if node.visible && scene.mesh(root).is_some() {
                leaves.push(root);
            }
        }
        leaves
    }

    fn verify_props(
        view: &mut WorldView,
        engine: &mut Engine,
        guid: u64,
        root: NodeHandle,
        step: impl Fn(&mut WorldView, &mut Engine, f32),
    ) {
        let wmo_path = view
            .client_actor_model(guid)
            .unwrap()
            .path
            .to_ascii_lowercase();
        let wmo = &view.wmo_sources[&wmo_path];
        let set = wmo.root.doodad_sets().first().unwrap();
        let lighting = PreparedWmoLighting::new(&wmo.environment).unwrap();
        let props = &view.client_actors.carriers[&root].props;
        let expected = (set.start..set.start + set.count)
            .map(|index| index as usize)
            .filter(|&index| !wmo.root.doodads()[index].model.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(
            props.iter().map(|prop| prop.index).collect::<Vec<_>>(),
            expected
        );
        let scene = engine.scene_manager.active_scene().unwrap();
        for prop in props {
            let raw = &wmo.root.doodads()[prop.index];
            let node = scene.node(prop.node).unwrap();
            assert_eq!(node.parent(), Some(root));
            assert_eq!(
                node.transform.position,
                menilla_assets::wow_to_myth(raw.position)
            );
            assert_eq!(
                node.transform.rotation,
                menilla_assets::coords::wow_rotation(raw.orientation)
            );
            assert_eq!(node.transform.scale, Vec3::splat(raw.scale));
        }
        let solid = props.iter().find(|prop| prop.solid).unwrap();
        let solid_node = solid.node;
        let solid_path = solid.path.clone();
        let interior = props
            .iter()
            .find(|prop| {
                matches!(
                    lighting.base(prop.index),
                    Some(menilla_assets::source_world_lights::DoodadBase::Interior(_))
                )
            })
            .expect("a stock ship has cabin furniture")
            .node;
        let prop_nodes: Vec<_> = props.iter().map(|prop| prop.node).collect();
        let solid_count = props.iter().filter(|prop| prop.solid).count();
        let mut ship = view.options.anchor_wow;
        ship[2] += 80.;
        let mut projected = None;
        let probe_key = format!("menilla-model-{interior:?}");
        let mut probe_slot = None;
        for yaw in [0., 0.45] {
            ship[0] += 8.;
            view.update_client_transport_pose(
                engine,
                guid,
                ship,
                Quat::from_rotation_z(yaw).to_array(),
            )
            .unwrap();
            step(view, engine, 0.05);
            let slot = view
                .lights
                .probe_slot(&probe_key)
                .expect("cabin prop has a live probe slot");
            assert_eq!(
                *probe_slot.get_or_insert(slot),
                slot,
                "the baked cabin probe follows its instance"
            );
            let geometry = view.client_collision_geometry(engine).unwrap();
            let supports = geometry
                .meshes
                .iter()
                .filter(|mesh| view.client_transport_for_support(mesh.source_id) == Some(guid))
                .collect::<Vec<_>>();
            assert_eq!(supports.len(), solid_count + 1);
            let BodyShape::Triangles(tris) = &supports[1].shape else {
                panic!("ship cargo must use its authored triangle hull");
            };
            let hull = &view.collision_models[&solid_path];
            let scene = engine.scene_manager.active_scene().unwrap();
            let frame = scene.world_transform(solid_node).unwrap();
            let wanted = hull.indices[..3].iter().map(|&index| {
                frame.transform_point3(menilla_assets::wow_to_myth(hull.positions[index as usize]))
            });
            for (&actual, wanted) in tris[0].iter().zip(wanted) {
                assert!(
                    Vec3::from(actual).abs_diff_eq(wanted, 0.002),
                    "authored hull must move and rotate with its MODD"
                );
            }
            let point = Vec3::from(tris[0][0]);
            if let Some(previous) = projected.replace(point) {
                assert!(point.distance(previous) > 1.);
            }
        }
        let reference = projected.unwrap() + view.origin;
        let eye = reference + Vec3::new(3., 2., 4.);
        let camera = view.camera.node;
        let rotation = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            scene
                .edit_node(camera)
                .set_position_vec(eye - view.origin)
                .look_at(reference - view.origin);
            scene
                .camera_mut(camera)
                .unwrap()
                .set_aa_mode(myth::resources::AntiAliasingMode::None);
            scene.node(camera).unwrap().transform.rotation
        };
        view.set_client_camera(engine, menilla_assets::myth_to_wow(eye), rotation)
            .unwrap();
        step(view, engine, 0.05);
        // Move the fully installed ship while its cargo is in the unrestricted
        // exterior. Compare with the full writer at exactly this pose and time.
        ship[0] += 0.5;
        view.update_client_transport_pose(engine, guid, ship, Quat::from_rotation_z(0.46).to_array())
            .unwrap();
        engine.scene_manager.active_scene_mut().unwrap().flush_render_state();
        let publish = |view: &mut WorldView, engine: &mut Engine| {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            view.rooms
                .publish_models(scene, view.origin, 0., &mut view.lights, &view.last_light.unwrap())
                .unwrap();
        };
        publish(view, engine);
        let optimized = view.model_publication_profile();
        let render = |view: &mut WorldView, engine: &mut Engine| {
            view.prepare_render(engine).unwrap();
            view.compose(engine).unwrap().0.render();
            engine.readback_pixels().unwrap()
        };
        let observe = |view: &mut WorldView, engine: &mut Engine| {
            view.client_collision_geometry(engine).unwrap();
            let scene = engine.scene_manager.active_scene().unwrap();
            let state = view.rooms.publication_snapshot(scene, &engine.assets);
            let visible = visible_mesh_leaves(scene, prop_nodes.iter().copied());
            let center = Vec3::from(scene.world_transform(root).unwrap().translation);
            let mut picking = ClientPicking::default();
            let mut hits = Vec::new();
            for x in [-4., 0., 4.] {
                for z in [-4., 0., 4.] {
                    let ray = PickRay {
                        origin: center + Vec3::new(x, 60., z),
                        direction: Vec3::NEG_Y,
                    };
                    let hit = view.client_pick_ray(engine, &mut picking, ray, [guid], |_| {
                        Some(ClientPickFacts {
                            kind: PickKind::Object { interactive: true },
                            admitted: true,
                            selectable: true,
                            mounted: false,
                        })
                    });
                    hits.push(hit.unwrap());
                }
            }
            (state, visible, hits, render(view, engine))
        };
        let cached = observe(view, engine);
        view.rooms.set_visibility_reuse(false);
        publish(view, engine);
        let full = observe(view, engine);
        view.rooms.set_visibility_reuse(true);
        assert_eq!(cached.0, full.0, "all material, effect and visibility gates");
        assert_eq!(cached.1, full.1, "the same authored cargo leaves draw");
        assert_eq!(cached.2, full.2, "posed ship picking");
        assert_eq!(cached.3, full.3, "actual same-clock GPU readback");
        let picked = full.2.iter().filter(|hit| hit.object.is_some()).count();
        assert!(picked > 0 && !full.1.is_empty());
        if let Some(optimized) = optimized {
            assert!(optimized.moving_carrier_parts_reused > 0);
            eprintln!(
                "moving ship: {}/{} moving prop leaves kept their gates, {} visible prop leaves, {picked}/9 ship picks",
                optimized.moving_carrier_parts_reused, optimized.moving_carrier_parts, full.1.len(),
            );
        }
        let leaves = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            let deck_leaves = visible_mesh_leaves(
                scene,
                scene
                    .node(root)
                    .unwrap()
                    .children()
                    .iter()
                    .copied()
                    .filter(|node| !prop_nodes.contains(node)),
            );
            for leaf in deck_leaves {
                scene.edit_node(leaf).set_visible(false);
            }
            visible_mesh_leaves(scene, prop_nodes)
        };
        assert!(!leaves.is_empty());
        let with_props = render(view, engine);
        for leaf in leaves {
            engine
                .scene_manager
                .active_scene_mut()
                .unwrap()
                .edit_node(leaf)
                .set_visible(false);
        }
        let control = render(view, engine);
        assert!(
            with_props
                .chunks_exact(4)
                .zip(control.chunks_exact(4))
                .filter(|(with, without)| with != without)
                .count()
                > 8,
            "the device must render the installed ship MODDs"
        );

        assert!(view.remove_client_actor(engine, guid));
        step(view, engine, 0.05);
        let geometry = view.client_collision_geometry(engine).unwrap();
        assert!(geometry
            .meshes
            .iter()
            .all(|mesh| view.client_transport_for_support(mesh.source_id) != Some(guid)));
        assert!(engine
            .scene_manager
            .active_scene()
            .unwrap()
            .node(solid_node)
            .is_none());
        assert!(view.lights.probe_slot(&probe_key).is_none());
    }

    #[test]
    #[ignore = "requires installed read-only WoW MPQs and a headless GPU; stock ship sails"]
    fn installed_ship_sails_follow_phase_and_finish_callbacks() {
        let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
        let mut view = WorldView::load_client_at(
            &mut engine,
            crate::ViewOptions {
                data,
                ..Default::default()
            },
            100.,
        )
        .unwrap();
        let guid = 0xF120_0000_0000_0001;
        assert!(!view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        let fields = ObjectFields::from_pairs(&[
            (2, 0x21),
            (4, 1f32.to_bits()),
            (8, 3015),
            (13, 1f32.to_bits()),
            (14, 1),
            (21, 15),
        ]);
        let input = ActorInput {
            guid,
            kind: EntityKind::GameObject,
            fields: &fields,
            position_wow: view.options.anchor_wow,
            orientation: 0.,
        };
        let ActorStatus::Ready(root) = view
            .observe_client_actor(&mut engine, input, ActorChange::Create)
            .unwrap()
        else {
            panic!("stock ship WMO should load");
        };
        let host = |view: &WorldView| {
            let hosts = &view.client_actors.carriers[&root].hosts;
            assert_eq!(
                hosts.len(),
                1,
                "the default set contains one phase-animated sail prop"
            );
            (hosts[0].node, hosts[0].active)
        };
        let (sails, _) = host(&view);
        assert_eq!(
            engine
                .scene_manager
                .active_scene()
                .unwrap()
                .node(sails)
                .unwrap()
                .parent(),
            Some(root)
        );
        let step = |view: &mut WorldView, engine: &mut Engine, dt| {
            // load_client_at opts into the native session's external virtual
            // clock. update advances wall time, so publish the virtual sample
            // as NativeClient does before progressing the actual mixer.
            view.set_client_clock(view.seconds + f64::from(dt)).unwrap();
            view.update(engine, dt).unwrap();
            engine.update(dt);
        };
        let playing = |view: &WorldView, engine: &Engine, id| {
            let (node, active) = host(view);
            let arm = active.expect("current sail sequence");
            assert_eq!(arm.clip.id, id);
            let scene = engine.scene_manager.active_scene().unwrap();
            let action = scene
                .animation_mixers
                .get(node)
                .unwrap()
                .get_action_by_handle(arm.action)
                .unwrap();
            assert!(action.enabled);
            (action.time, arm.until)
        };
        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (first_time, finish) = playing(&view, &engine, ACCELERATE);
        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, false)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (second_time, finish_again) = playing(&view, &engine, ACCELERATE);
        assert!(
            second_time > first_time,
            "an unchanged timetable phase must not re-arm"
        );
        assert_eq!(finish, finish_again);

        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (_, finish) = playing(&view, &engine, ACCELERATE);
        assert!(
            finish > finish_again,
            "a fresh clock reapplies the current phase"
        );

        let remaining = finish - view.seconds as f32 + 0.01;
        step(&mut view, &mut engine, remaining);
        playing(&view, &engine, CRUISE);
        assert!(view
            .update_client_transport_animation(&mut engine, guid, DECELERATE, false)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (_, finish) = playing(&view, &engine, DECELERATE);
        let remaining = finish - view.seconds as f32 + 0.01;
        step(&mut view, &mut engine, remaining);
        playing(&view, &engine, STAND);
        verify_props(&mut view, &mut engine, guid, root, step);
    }
}
