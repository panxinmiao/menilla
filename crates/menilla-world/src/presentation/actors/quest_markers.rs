//! Actual overhead M2s from pinned631 quest_markers/mod.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    runtime::pose::{self, EquipmentPose},
    WorldView,
};
use anyhow::{ensure, Context, Result};
use benilla_formats::Billboard;
use menilla_assets::{
    material_animation::ModelAnimationKind, model_prepare::M2Source,
    source_attachments::AttachmentPoints, PreparedRig, PublishedModel, SharedSceneClock,
};
use myth::{
    assets::SceneHandle,
    prelude::*,
    scene::{BehaviorContext, BehaviorMetadata, BehaviorOwner, BehaviorPhase, BehaviorResult},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

/// Facts from the actual status/name/mount/taxi owners, not inferred from range
/// or from a descriptor whose visual has not been built yet.
#[derive(Clone, Copy, Debug, Default)]
pub struct QuestMarkerInput {
    pub guid: u64,
    pub status: Option<u32>,
    pub mounted: bool,
    pub name_shown: bool,
    pub vplate_shown: bool,
    /// None is unknown/unbound; it must never produce the green marker.
    pub flight_known: Option<bool>,
}

pub fn marker_model(status: u32) -> Option<&'static str> {
    match status {
        1 => Some("Interface\\Buttons\\TalkToMeGrey.m2"),
        3 => Some("Interface\\Buttons\\TalkToMeQuestion_Grey.m2"),
        4 => Some("Interface\\Buttons\\TalkToMeQuestion_LTBlue.m2"),
        5 => Some("Interface\\Buttons\\TalkToMe.m2"),
        6 | 7 => Some("Interface\\Buttons\\TalkToMeQuestionMark.m2"),
        _ => None,
    }
}

fn wanted(input: &QuestMarkerInput) -> Option<&'static str> {
    input.status.and_then(marker_model).or_else(|| {
        (input.flight_known == Some(false)).then_some("Interface\\Buttons\\TalkToMeGreen.m2")
    })
}

/// 29 is preferred only with a real mount visual; neither attachment means
/// invisible. This deliberately has no namepoint/bounding-box fallback.
pub fn overhead_slot(points: &AttachmentPoints, mounted: bool) -> Option<u16> {
    if mounted && points.contains_key(&29) {
        Some(29)
    } else if points.contains_key(&18) {
        Some(18)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug)]
pub enum MarkerAnchor {
    Waiting,
    NoAnchor,
    Ready {
        body_root: NodeHandle,
        joint: NodeHandle,
        offset: Vec3,
        slot: u16,
    },
}

struct MarkerAsset {
    model: PublishedModel,
    rig: Arc<PreparedRig>,
    billboard: Option<Billboard>,
}
struct Instance {
    path: &'static str,
    root: Option<NodeHandle>,
    body_root: Option<NodeHandle>,
    slot: Option<u16>,
    no_anchor: bool,
    raised: Option<bool>,
    pose: Option<Arc<Mutex<Arm>>>,
}
impl Instance {
    fn new(path: &'static str) -> Self {
        Self {
            path,
            root: None,
            body_root: None,
            slot: None,
            no_anchor: false,
            raised: None,
            pose: None,
        }
    }
}

/// Keep this owner until its scene nodes have been removed. It automatically
/// clears stale scene leases on a reload, and clear is safe after scene removal.
#[derive(Default)]
pub struct QuestMarkerRenderer {
    scene: Option<SceneHandle>,
    assets: BTreeMap<&'static str, MarkerAsset>,
    anchors: BTreeMap<String, AttachmentPoints>,
    live: BTreeMap<u64, Instance>,
}
impl QuestMarkerRenderer {
    pub fn clear(&mut self, engine: &mut Engine) {
        if let Some(scene) = self
            .scene
            .and_then(|s| engine.scene_manager.get_scene_mut(s))
        {
            for marker in self.live.values() {
                if let Some(root) = marker.root {
                    scene.remove_node(root);
                }
            }
        }
        self.live.clear();
        self.assets.clear();
        self.anchors.clear();
        self.scene = None;
    }
    pub fn diagnostics(&self, engine: &Engine) -> Value {
        let scene = self.scene.and_then(|s| engine.scene_manager.get_scene(s));
        json!({"models": self.assets.len(), "instances": self.live.iter().map(|(&guid,m)| {
            let arm = m.pose.as_ref().map(|p| p.lock().expect("marker arm poisoned").clone());
            let world = m.root.and_then(|r| scene?.world_transform(r));
            let bones = m.root.and_then(|r|scene?.animation_mixers.get(r)).map(|mixer|
                mixer.rig().bones.iter().filter_map(|&b|scene?.world_transform(b)
                    .map(|m|Mat4::from(m).to_cols_array())).collect::<Vec<_>>());
            let palette_writers = m.root.zip(scene).map(|(root,scene)|scene.behavior_instances().filter(|b|
                b.metadata().id == format!("wow-palette-source-{root:?}")
                    || b.metadata().id == format!("wow-palette-facing-{root:?}")).count());
            let card_bands = self.assets.get(m.path).and_then(|a|a.billboard.as_ref()).map(|card|
                card.seq_translations.iter().map(|(id,band)|json!({"id":id,"duration_ms":band.duration_ms,
                    "first":band.sample(0),"half":band.sample(band.duration_ms/2)})).collect::<Vec<_>>());
            json!({"guid":guid,"path":m.path,"slot":m.slot,"no_anchor":m.no_anchor,
                "built":m.root.is_some_and(|r|scene.is_some_and(|s|s.node(r).is_some())),
                "raised":m.raised,"animation":arm.as_ref().map(|a|a.anim_id),
                "armed_ms":arm.map(|a|a.armed_ms),
                "world":world.map(|w|Mat4::from(w).to_cols_array()),"bone_worlds":bones,
                "imported_palette_writers":palette_writers,"card_bands":card_bands,
                "source_batches":self.assets.get(m.path).map(|a|a.model.drawable_batches)})
        }).collect::<Vec<_>>()})
    }
}

impl WorldView {
    /// Read the currently published body's actual joints. Immutable attachment
    /// tables are cached by source M2, never by a mutable gameplay descriptor.
    pub fn client_marker_anchor(
        &self,
        engine: &Engine,
        guid: u64,
        mounted: bool,
        tables: &mut BTreeMap<String, AttachmentPoints>,
    ) -> Result<MarkerAnchor> {
        let Some(actor) = self.client_actors.actors.get(&guid) else {
            return Ok(MarkerAnchor::Waiting);
        };
        let (Some(root), Some(decoded)) = (actor.root, actor.decoded.as_ref()) else {
            return Ok(MarkerAnchor::Waiting);
        };
        let Some(rig) = &decoded.source_rig else {
            return Ok(MarkerAnchor::NoAnchor);
        };
        let source = decoded.metadata["source_m2"]
            .as_str()
            .context("marker body source path missing")?;
        // Creature DBC names retain .mdx aliases in metadata. Resolve the
        // archive name exactly as the unit decoder, without an error-cube arm.
        let path = benilla_formats::m2_file_name(source).context("marker body model is not M2")?;
        if !tables.contains_key(&path) {
            tables.insert(
                path.clone(),
                menilla_assets::source_attachments::read(&self.chain.read(&path)?, &rig.skeleton)?,
            );
        }
        let points = &tables[&path];
        let Some(slot) = overhead_slot(points, mounted) else {
            return Ok(MarkerAnchor::NoAnchor);
        };
        let &(bone, offset) = &points[&slot];
        let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) else {
            return Ok(MarkerAnchor::Waiting);
        };
        let Some(mixer) = scene.animation_mixers.get(root) else {
            return Ok(MarkerAnchor::Waiting);
        };
        let name = format!("m2_bone_{bone}");
        let Some(joint) = mixer
            .rig()
            .bones
            .iter()
            .copied()
            .find(|&n| scene.name(n) == Some(name.as_str()))
        else {
            return Ok(MarkerAnchor::NoAnchor);
        };
        Ok(MarkerAnchor::Ready {
            body_root: root,
            joint,
            offset: Vec3::from_array(offset),
            slot,
        })
    }

    /// Run after actor publication/pose submission and before Engine::update.
    /// The one AfterAnimation marker pose reads the same frame's live joint and
    /// camera matrices, including the once-baked counter-scale.
    pub fn update_client_quest_markers(
        &mut self,
        engine: &mut Engine,
        renderer: &mut QuestMarkerRenderer,
        inputs: &[QuestMarkerInput],
        now: f64,
    ) -> Result<()> {
        if renderer.scene != Some(self.scene_handle) {
            renderer.clear(engine);
            renderer.scene = Some(self.scene_handle);
        }
        let desired: BTreeMap<_, _> = inputs
            .iter()
            .filter_map(|input| wanted(input).map(|path| (input.guid, (path, input))))
            .collect();
        let mut stale = Vec::new();
        for (&guid, marker) in &renderer.live {
            if desired
                .get(&guid)
                .is_none_or(|(path, _)| *path != marker.path)
            {
                stale.push(guid);
                continue;
            }
            if let Some(root) = marker.root {
                let alive = engine
                    .scene_manager
                    .get_scene(self.scene_handle)
                    .is_some_and(|s| s.node(root).is_some());
                let mounted = desired[&guid].1.mounted;
                let anchor =
                    self.client_marker_anchor(engine, guid, mounted, &mut renderer.anchors)?;
                let moved = matches!(anchor, MarkerAnchor::Ready { body_root,slot,.. }
                    if Some(slot) != marker.slot || Some(body_root) != marker.body_root);
                if !alive || moved {
                    stale.push(guid);
                }
            }
        }
        for guid in stale {
            if let Some(old) = renderer.live.remove(&guid) {
                if let Some(root) = old.root {
                    if let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) {
                        scene.remove_node(root);
                    }
                }
            }
        }
        for (&guid, &(path, input)) in &desired {
            if !renderer.assets.contains_key(path) {
                let file = menilla_assets::model_prepare::model_file_name(path);
                let bytes = self.chain.read(&file)?;
                let source = M2Source::read(&bytes)?;
                let directory = file.rsplit_once('\\').map_or("", |(dir, _)| dir);
                let meshes = benilla_formats::parse_m2_render_submeshes(&bytes, directory, &[])?;
                let aliases = source.alias("idle", 0).into_iter().collect::<Vec<_>>();
                let decoded = source.decode(
                    &mut self.chain,
                    &file,
                    &bytes,
                    &meshes,
                    &HashMap::new(),
                    &aliases,
                )?;
                let billboard = decoded.meshes.iter().find_map(|m| m.billboard.clone());
                let rig = decoded
                    .source_rig
                    .clone()
                    .context("marker raw source rig missing")?;
                // The authored question M2s have one cylindrical-billboard bone.
                // A generalized rigless-card hierarchy is not silently invented.
                ensure!(
                    billboard.is_none() || rig.skeleton.bones.len() == 1,
                    "marker card requires its authored single bone"
                );
                let model = menilla_assets::publish_decoded_model(
                    &engine.assets,
                    &decoded,
                    Some(self.lights.bindings()),
                )?;
                model.set_source_origin(&engine.assets, self.origin);
                renderer.assets.insert(
                    path,
                    MarkerAsset {
                        model,
                        rig,
                        billboard,
                    },
                );
            }
            let marker = renderer
                .live
                .entry(guid)
                .or_insert_with(|| Instance::new(path));
            let asset = &renderer.assets[path];
            if marker.root.is_none() && !marker.no_anchor {
                match self.client_marker_anchor(
                    engine,
                    guid,
                    input.mounted,
                    &mut renderer.anchors,
                )? {
                    MarkerAnchor::Waiting => continue,
                    MarkerAnchor::NoAnchor => {
                        marker.no_anchor = true;
                        continue;
                    }
                    MarkerAnchor::Ready {
                        body_root,
                        joint,
                        offset,
                        slot,
                    } => {
                        let prefab = engine
                            .assets
                            .prefabs
                            .get(asset.model.handle)
                            .context("marker prefab removed")?;
                        let scene = engine
                            .scene_manager
                            .get_scene_mut(self.scene_handle)
                            .context("marker scene removed")?;
                        let root = scene.instantiate(prefab.as_ref());
                        scene.attach(root, joint);
                        scene.edit_node(root).set_position_vec(offset);
                        let arm = Arc::new(Mutex::new(Arm {
                            anim_id: 0,
                            armed_at: now,
                            armed_ms: millis(now),
                        }));
                        let installed = (|| {
                            let mut scale =
                                BehaviorMetadata::new(format!("quest-marker-scale-{root:?}"));
                            scale.owner = BehaviorOwner::Node(root);
                            scale.phase = BehaviorPhase::AfterAnimation;
                            scene.add_behavior(
                                scale,
                                SeatScale {
                                    root,
                                    joint,
                                    scaled: false,
                                },
                            )?;
                            let mut pose = MarkerPose::bind(
                                scene,
                                root,
                                self.camera.node,
                                asset,
                                arm.clone(),
                                self.scene_clock.clone(),
                            )?;
                            pose.arm_low()?;
                            let mut metadata =
                                BehaviorMetadata::new(format!("quest-marker-pose-{root:?}"));
                            metadata.owner = BehaviorOwner::Node(root);
                            metadata.phase = BehaviorPhase::AfterAnimation;
                            scene.add_behavior(metadata, pose)?;
                            asset.model.attach_runtime_with_lighting(
                                scene,
                                &engine.assets,
                                root,
                                self.camera.node,
                                self.scene_clock.clone(),
                                ModelAnimationKind::PlacedDoodad,
                                self.lights.bindings(),
                            )?;
                            // MarkerPose alone applies billboard/parent-frame laws.
                            // It also owns its raw globals/card pulse: the generic
                            // imported channel writer must not overwrite that pose.
                            scene.remove_behavior(&format!("menilla-global-sequences-{root:?}"));
                            // This root has no equipment subtree. The general
                            // creature claim helper would reinstall these for
                            // a quest-marker owner, overwriting its bob with TRS.
                            scene.remove_behavior(&format!("wow-palette-source-{root:?}"));
                            scene.remove_behavior(&format!("wow-palette-facing-{root:?}"));
                            Ok::<_, anyhow::Error>(())
                        })();
                        if let Err(error) = installed {
                            scene.remove_node(root);
                            return Err(error);
                        }
                        marker.root = Some(root);
                        marker.body_root = Some(body_root);
                        marker.slot = Some(slot);
                        marker.pose = Some(arm);
                    }
                }
            }
            let raised = input.name_shown || input.vplate_shown;
            if marker.root.is_some() && marker.raised != Some(raised) {
                marker.raised = Some(raised);
                let wanted = if raised { 190 } else { 0 };
                let exists = asset.rig.animations.iter().any(|a| a.anim_id == wanted);
                // The ? card explicitly falls back to its low bob. A plain !
                // without the requested clip retains the currently playing one.
                if exists || asset.billboard.is_some() {
                    *marker
                        .pose
                        .as_ref()
                        .unwrap()
                        .lock()
                        .expect("marker arm poisoned") = Arm {
                        anim_id: if exists { wanted } else { 0 },
                        armed_at: now,
                        armed_ms: millis(now),
                    };
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Arm {
    anim_id: u16,
    armed_at: f64,
    armed_ms: u32,
}
fn millis(now: f64) -> u32 {
    (now * 1000.) as u64 as u32
}

struct SeatScale {
    root: NodeHandle,
    joint: NodeHandle,
    scaled: bool,
}
impl SceneLogic for SeatScale {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        if self.scaled {
            return Ok(());
        }
        let Some(world) = context.world_transform(self.joint) else {
            return Ok(());
        };
        let l = world.matrix3.x_axis.length();
        if l <= 0. {
            return Ok(());
        }
        if l != 1. {
            context.edit_transform(self.root, |tf| tf.scale = Vec3::splat(1. / l));
        }
        self.scaled = true;
        Ok(())
    }
}

struct MarkerPose {
    root: NodeHandle,
    camera: NodeHandle,
    rig: Arc<PreparedRig>,
    joints: Vec<NodeHandle>,
    parents: Vec<Option<usize>>,
    arm: Arc<Mutex<Arm>>,
    clock: SharedSceneClock,
    pose: EquipmentPose,
    billboard: Option<Billboard>,
    gseq_attach: Option<u32>,
}
impl MarkerPose {
    fn bind(
        scene: &mut Scene,
        root: NodeHandle,
        camera: NodeHandle,
        asset: &MarkerAsset,
        arm: Arc<Mutex<Arm>>,
        clock: SharedSceneClock,
    ) -> Result<Self> {
        let mixer = scene
            .animation_mixers
            .get_mut(root)
            .context("marker rig missing")?;
        mixer.set_pose_evaluation_enabled(false);
        let bones = mixer.rig().bones.clone();
        let joints = (0..asset.rig.skeleton.bones.len())
            .map(|i| {
                let name = format!("m2_bone_{i}");
                bones
                    .iter()
                    .copied()
                    .find(|&b| scene.name(b) == Some(name.as_str()))
                    .context("marker source bone missing")
            })
            .collect::<Result<Vec<_>>>()?;
        let parents = joints
            .iter()
            .map(|&n| {
                scene
                    .node(n)
                    .and_then(|n| n.parent())
                    .and_then(|parent| joints.iter().position(|&n| n == parent))
            })
            .collect();
        Ok(Self {
            root,
            camera,
            rig: asset.rig.clone(),
            joints,
            parents,
            arm,
            clock,
            pose: EquipmentPose::default(),
            billboard: asset.billboard.clone(),
            gseq_attach: None,
        })
    }
    fn arm_low(&mut self) -> Result<()> {
        ensure!(
            self.rig.animations.iter().any(|a| a.anim_id == 0),
            "marker has no low animation"
        );
        Ok(())
    }
}
impl SceneLogic for MarkerPose {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        let (Some(root), Some(camera)) = (
            context.world_transform(self.root),
            context.world_transform(self.camera),
        ) else {
            return Ok(());
        };
        let now = self.clock.get();
        let arm = self.arm.lock().expect("marker arm poisoned").clone();
        if let Some(card) = &self.billboard {
            // Same parsed millisecond band as BillboardCard::seq_translation;
            // bob before facing, so a raised ? does not translate toward the camera.
            let band = card
                .seq_translations
                .iter()
                .find(|(id, _)| *id == arm.anim_id)
                .or_else(|| card.seq_translations.iter().find(|(id, _)| *id == 0));
            let bob = band.map_or(Vec3::ZERO, |(_, a)| {
                menilla_assets::wow_to_myth(a.sample(millis(now).wrapping_sub(arm.armed_ms)))
            });
            let attach = *self.gseq_attach.get_or_insert(millis(now));
            let pulse = card.scale_anim.as_ref().map_or(Vec3::ONE, |a| {
                Vec3::from_array(a.sample(millis(now).wrapping_sub(attach)))
            });
            let (scale, rotation, translation) = root.to_scale_rotation_translation();
            let view = camera.to_scale_rotation_translation().1;
            let facing = menilla_assets::billboard::billboard_basis(
                card.kind,
                rotation,
                view * -Vec3::Z,
                view * Vec3::X,
                view * Vec3::Y,
            );
            let pivot = menilla_assets::wow_to_myth(card.pivot);
            let position = translation + rotation * ((pivot + bob) * scale);
            let matrix = root.inverse()
                * Affine3A::from_scale_rotation_translation(scale * pulse, facing, position);
            context
                .scene_mut()
                .set_node_local_affine_override(self.joints[usize::from(card.bone)], Some(matrix));
        } else {
            let clip = self
                .rig
                .animations
                .iter()
                .find(|a| a.anim_id == arm.anim_id);
            let time = clip.map_or(0., |clip| {
                if clip.duration > 0. {
                    ((now - arm.armed_at).max(0.) % f64::from(clip.duration)) as f32
                } else {
                    0.
                }
            });
            let models = self
                .pose
                .sample_prop(
                    &self.rig.skeleton,
                    &self.rig.globals,
                    clip.map(AsRef::as_ref),
                    time,
                    now,
                    Some((root, camera)),
                )
                .map_err(|e| e.to_string())?;
            let basis = pose::math::basis();
            for (index, &node) in self.joints.iter().enumerate() {
                let matrix = self.parents[index]
                    .map_or(models[index], |p| models[p].inverse() * models[index]);
                context.scene_mut().set_node_local_affine_override(
                    node,
                    Some(Affine3A::from_mat4(basis * matrix * basis.inverse())),
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overhead_mount_selection_has_no_fallback_and_quest_outranks_unknown_taxi() {
        let only29 = BTreeMap::from([(29, (0, [0.; 3]))]);
        assert_eq!(overhead_slot(&only29, false), None);
        assert_eq!(overhead_slot(&only29, true), Some(29));
        let both = BTreeMap::from([(18, (0, [0.; 3])), (29, (0, [0.; 3]))]);
        assert_eq!(overhead_slot(&both, false), Some(18));
        assert_eq!(overhead_slot(&both, true), Some(29));
        assert_eq!(
            wanted(&QuestMarkerInput {
                status: Some(5),
                flight_known: Some(false),
                ..Default::default()
            }),
            marker_model(5)
        );
        assert!(wanted(&QuestMarkerInput {
            status: Some(2),
            flight_known: None,
            ..Default::default()
        })
        .is_none());
    }
    #[test]
    fn scale_is_baked_from_the_actual_joint_once_and_identity_is_an_exact_noop() {
        let mut scene = Scene::new();
        // The real actor prefab is rooted in the scene. create_node is an
        // unattached factory; it cannot stand in for that live hierarchy.
        let joint = scene.add_node(Node::new());
        let seat = scene.add_to_parent(Node::new(), joint);
        scene.edit_node(joint).set_scale(2.);
        let mut metadata = BehaviorMetadata::new("marker scale");
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene
            .add_behavior(
                metadata,
                SeatScale {
                    root: seat,
                    joint,
                    scaled: false,
                },
            )
            .unwrap();
        scene.update(&myth::resources::Input::default(), 0.);
        assert_eq!(scene.node(seat).unwrap().transform.scale, Vec3::splat(0.5));
        scene.edit_node(joint).set_scale(4.);
        scene.update(&myth::resources::Input::default(), 0.);
        assert_eq!(scene.node(seat).unwrap().transform.scale, Vec3::splat(0.5));
        let identity = scene.add_node(Node::new());
        let untouched = scene.add_to_parent(Node::new(), identity);
        scene.edit_node(untouched).set_scale(3.);
        let mut metadata = BehaviorMetadata::new("identity marker scale");
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene
            .add_behavior(
                metadata,
                SeatScale {
                    root: untouched,
                    joint: identity,
                    scaled: false,
                },
            )
            .unwrap();
        scene.update(&myth::resources::Input::default(), 0.);
        assert_eq!(
            scene.node(untouched).unwrap().transform.scale,
            Vec3::splat(3.)
        );
    }
}
