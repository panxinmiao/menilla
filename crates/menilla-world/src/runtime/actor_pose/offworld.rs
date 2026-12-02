//! A UI model's idle source pose, sampled from its owning view's existing clock.
#[cfg(feature = "ui")]
pub(crate) mod pane;

use super::source_driver::GripPoses;
use crate::runtime::{
    pose::{self, EquipmentPose},
    wow_material_animation::SceneClock,
};
use anyhow::{ensure, Context, Result};
use menilla_assets::{DecodedModel, PreparedRig};
use myth::{
    prelude::*,
    resources::Input,
    scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase},
};
use std::sync::{Arc, OnceLock};

/// Install before equipment/material hosts. Portraits freeze by leaving this
/// same view clock at zero; no Myth action or second animation clock is armed.
/// Like source UI file panes, the body palette has no world-camera facing pass.
pub fn install(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    idle: &str,
    clock: &SceneClock,
) -> Result<()> {
    install_inner(scene, root, model, idle, clock, clock.now(), false)
}

/// Glue BoothMotion::Loop runs the idle sequence repeatedly even when its file
/// flag is one-shot. A redress of the same body retains its original age anchor.
pub fn install_looping_at(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    idle: &str,
    clock: &SceneClock,
    attached: f64,
) -> Result<()> {
    install_inner(scene, root, model, idle, clock, attached, true)
}

/// A selection/creation body owns one equipment bake per root. Bind its hands
/// once the attachment hosts have been installed and before the first pose tick.
pub fn bind_glue_character_grip(scene: &Scene, root: NodeHandle, model: &DecodedModel) {
    let Some(equipment) = crate::runtime::source_equipment::binding(scene, root) else {
        return;
    };
    let grip = equipment.hand_grip();
    if grip == [false; 2] {
        return;
    }
    let pose = scene
        .behavior_instances()
        .filter(|entry| entry.metadata().owner == BehaviorOwner::Node(root))
        .find_map(|entry| (entry.logic() as &dyn std::any::Any).downcast_ref::<OffworldPose>());
    if let Some(pose) = pose {
        pose.grip
            .get_or_init(|| (GripPoses::from_model(model), grip));
    }
}

fn install_inner(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    idle: &str,
    clock: &SceneClock,
    attached: f64,
    force_loop: bool,
) -> Result<()> {
    if model.bones.is_empty() {
        return Ok(());
    }
    let id = format!("wow-actor-pose-{root:?}");
    ensure!(
        !scene.behavior_instances().any(|b| b.metadata().id == id),
        "UI source pose already installed"
    );
    let bound = bind(scene, root, model, idle)?;
    scene
        .animation_mixers
        .get_mut(root)
        .context("UI model rig missing")?
        .set_pose_evaluation_enabled(false);
    let sequence = bound.source.animations[bound.clip].seq_index;
    let duration = bound.source.animations[bound.clip].duration;
    let looping = force_loop || bound.source.animations[bound.clip].looping;
    let read_clock = clock.clone();
    pose::install_material_reader(
        scene,
        root,
        Arc::new(move || {
            Some((
                sequence,
                cursor(read_clock.now() - attached, duration, looping),
            ))
        }),
    )?;
    let mut metadata = BehaviorMetadata::new(id);
    metadata.owner = BehaviorOwner::Node(root);
    metadata.phase = BehaviorPhase::AfterAnimation;
    scene.add_behavior(
        metadata,
        OffworldPose {
            bound,
            clock: clock.clone(),
            attached,
            pose: EquipmentPose::default(),
            error: None,
            force_loop,
            grip: OnceLock::new(),
        },
    )?;
    menilla_assets::billboard::claim_source_pose_palette(scene, root)?;
    Ok(())
}

/// One source pose for inspection/export. Call after any ordinary scene update.
/// It uses the same raw sampler and affine publication as the live UI owner.
pub fn sample_at(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    name: &str,
    time: f32,
    global_time: f64,
) -> Result<()> {
    if model.bones.is_empty() {
        return Ok(());
    }
    bind(scene, root, model, name)?.publish(
        scene, &mut EquipmentPose::default(), time, global_time, None,
    )
}

/// Retain an inspection cursor through subsequent ordinary animation updates.
/// This owner never advances a clock.
pub fn install_fixed(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    name: &str,
    time: f32,
    global_time: f64,
) -> Result<()> {
    if model.bones.is_empty() {
        return Ok(());
    }
    let bound = bind(scene, root, model, name)?;
    scene
        .animation_mixers
        .get_mut(root)
        .context("inspection model rig missing")?
        .set_pose_evaluation_enabled(false);
    let sequence = bound.source.animations[bound.clip].seq_index;
    pose::install_material_reader(scene, root, Arc::new(move || Some((sequence, time))))?;
    let mut metadata = BehaviorMetadata::new(format!("wow-actor-pose-{root:?}"));
    metadata.owner = BehaviorOwner::Node(root);
    metadata.phase = BehaviorPhase::AfterAnimation;
    scene.add_behavior(
        metadata,
        FixedPose {
            bound,
            time,
            global_time,
            pose: EquipmentPose::default(),
        },
    )?;
    menilla_assets::billboard::claim_source_pose_palette(scene, root)?;
    Ok(())
}

fn bind(scene: &Scene, root: NodeHandle, model: &DecodedModel, name: &str) -> Result<BoundPose> {
    let name = model.metadata["clips"][name].as_str().unwrap_or(name);
    let source = model
        .source_rig
        .clone()
        .context("UI canonical source rig missing")?;
    let sequence = model.metadata["validation"]["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["name"].as_str() == Some(name))
        .and_then(|row| row["sequence_index"].as_u64())
        .map(|sequence| sequence as usize)
        .or_else(|| {
            source
                .names
                .iter()
                .find(|(_, label)| label.as_str() == name)
                .map(|(sequence, _)| *sequence)
        })
        .context("UI source idle sequence missing")?;
    let clip = source
        .animations
        .iter()
        .position(|clip| clip.seq_index == sequence)
        .context("UI source idle curve missing")?;
    let mixer = scene
        .animation_mixers
        .get(root)
        .context("UI model rig missing")?;
    let joints = model
        .bones
        .iter()
        .take(source.skeleton.bones.len())
        .map(|bone| {
            mixer
                .rig()
                .bones
                .iter()
                .copied()
                .find(|&node| scene.name(node) == Some(bone.name.as_str()))
                .context("UI source bone missing")
        })
        .collect::<Result<Vec<_>>>()?;
    let parents = joints
        .iter()
        .map(|&joint| {
            scene
                .node(joint)
                .and_then(|node| node.parent())
                .and_then(|parent| joints.iter().position(|&bone| bone == parent))
        })
        .collect();
    ensure!(
        joints.len() == source.skeleton.bones.len(),
        "UI decoded bone mapping is incomplete"
    );
    Ok(BoundPose {
        source,
        clip,
        joints,
        parents,
    })
}

fn cursor(age: f64, duration: f32, looping: bool) -> f32 {
    if duration <= 0. {
        0.
    } else if looping {
        age.max(0.).rem_euclid(f64::from(duration)) as f32
    } else {
        age.max(0.).min(f64::from(duration)) as f32
    }
}

struct OffworldPose {
    bound: BoundPose,
    clock: SceneClock,
    attached: f64,
    pose: EquipmentPose,
    error: Option<String>,
    force_loop: bool,
    grip: OnceLock<(GripPoses, [bool; 2])>,
}
struct BoundPose {
    source: Arc<PreparedRig>,
    clip: usize,
    joints: Vec<NodeHandle>,
    parents: Vec<Option<usize>>,
}
struct FixedPose {
    bound: BoundPose,
    pose: EquipmentPose,
    time: f32,
    global_time: f64,
}
impl SceneLogic for FixedPose {
    fn update(&mut self, scene: &mut Scene, _: &Input, _: f32) {
        if let Err(error) = self
            .bound
            .publish(scene, &mut self.pose, self.time, self.global_time, None)
        {
            eprintln!("Inspection source pose: {error:#}");
        }
    }
}
impl BoundPose {
    fn publish(
        &self,
        scene: &mut Scene,
        pose: &mut EquipmentPose,
        time: f32,
        global_time: f64,
        grip: Option<&(GripPoses, [bool; 2])>,
    ) -> Result<()> {
        let models = pose.sample_with_overlay(
            &self.source.skeleton,
            &self.source.globals,
            Some(&self.source.animations[self.clip]),
            time,
            global_time,
            None,
            |locals| {
                if let Some((poses, hands)) = grip {
                    poses.apply(locals, *hands);
                }
            },
        )?;
        self.write_joints(scene, &models)
    }

    fn write_joints(&self, scene: &mut Scene, models: &[Mat4]) -> Result<()> {
        let basis = pose::math::basis();
        let inverse = basis.inverse();
        for (index, &node) in self.joints.iter().enumerate() {
            let local = self.parents[index].map_or(models[index], |parent| {
                models[parent].inverse() * models[index]
            });
            let matrix = basis * local * inverse;
            ensure!(matrix.is_finite(), "UI source bone {index} is nonfinite");
            scene.set_node_local_affine_override(node, Some(Affine3A::from_mat4(matrix)));
        }
        Ok(())
    }
}
impl SceneLogic for OffworldPose {
    fn update(&mut self, scene: &mut Scene, _: &Input, _: f32) {
        let now = self.clock.now();
        let clip = &self.bound.source.animations[self.bound.clip];
        let time = cursor(
            now - self.attached,
            clip.duration,
            self.force_loop || clip.looping,
        );
        if let Err(error) = self.bound.publish(scene, &mut self.pose, time, now, self.grip.get())
        {
            if self.error.is_none() {
                eprintln!("UI source pose: {error:#}");
            }
            self.error = Some(error.to_string());
        }
    }
}
