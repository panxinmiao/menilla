//! Pinned benilla billboard_joint_palette: replace source joint frames rather
//! than split a welded mesh. All source indices, weights and descendants stay.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use benilla_formats::{ParentArm, ParentBasis};
use myth::math::{Mat3A, Vec3A};

#[derive(Clone, Copy)]
struct Joint {
    node: NodeHandle,
    parent: NodeHandle,
    root: NodeHandle,
    kind: Option<BillboardKind>,
    arm: Option<ParentArm>,
    bind: Vec3,
}

pub(super) fn attach(
    scene: &mut Scene,
    owner: NodeHandle,
    camera: CameraFrame,
    nodes: &[NodeHandle],
    admission: Option<InstanceAdmission>,
    globals: Option<GlobalChannels>,
) -> Result<usize> {
    let actor_id = format!("wow-actor-pose-{owner:?}");
    let doodad_id = format!("source-doodad-{owner:?}");
    let body_owned = scene
        .behavior_instances()
        .any(|behavior| behavior.metadata().id == actor_id || behavior.metadata().id == doodad_id);
    let mut joints = Vec::new();
    for &descriptor in nodes {
        let Some(name) = scene
            .name(descriptor)
            .and_then(|name| name.strip_prefix("wow_palette_"))
        else {
            continue;
        };
        let mut parts = name.split('_');
        let index: usize = parts
            .next()
            .context("palette source index missing")?
            .parse()?;
        let kind = match parts.next() {
            Some("None") => None,
            Some("Spherical") => Some(BillboardKind::Spherical),
            Some("LockX") => Some(BillboardKind::LockX),
            Some("LockY") => Some(BillboardKind::LockY),
            Some("LockZ") => Some(BillboardKind::LockZ),
            _ => anyhow::bail!("invalid palette kind {name}"),
        };
        let flags: u32 = parts
            .next()
            .context("palette parent arm missing")?
            .parse()?;
        let node = scene
            .node(descriptor)
            .and_then(|node| node.parent())
            .context("palette descriptor has no bone")?;
        anyhow::ensure!(
            scene.name(node) == Some(format!("m2_bone_{index}").as_str()),
            "palette descriptor attached to wrong bone"
        );
        let parent = scene
            .node(node)
            .and_then(|node| node.parent())
            .context("palette bone has no parent")?;
        let mut root = parent;
        while scene.name(root) != Some("model_root")
            && !scene
                .name(root)
                .is_some_and(|name| name.starts_with("wow_attachment_root_"))
        {
            root = scene
                .node(root)
                .and_then(|node| node.parent())
                .context("palette model root missing")?;
        }
        // The torso mixer owns only the source body rig. Equipment keeps its
        // own palette below its authored attachment, including on mixed poses.
        if body_owned && scene.name(root) == Some("model_root") {
            continue;
        }
        joints.push((
            index,
            Joint {
                node,
                parent,
                root,
                kind,
                arm: ParentArm::from_bone_flags(flags),
                bind: scene.node(descriptor).unwrap().transform.position,
            },
        ));
    }
    // Follow the actual hierarchy even when a valid file uses non-topological
    // bone indices. Context reads refresh an edited ancestor before its child.
    joints.sort_by_key(|(index, joint)| {
        let mut depth = 0;
        let mut current = joint.parent;
        while current != joint.root {
            depth += 1;
            let Some(parent) = scene.node(current).and_then(|node| node.parent()) else {
                break;
            };
            current = parent;
        }
        (depth, *index)
    });
    let joints: Vec<_> = joints.into_iter().map(|(_, joint)| joint).collect();
    if joints.is_empty() {
        if let Some(globals) = globals { globals.install(scene, owner)?; }
        return Ok(0);
    }
    let mut before = BehaviorMetadata::new(format!("wow-palette-source-{owner:?}"));
    before.owner = BehaviorOwner::Node(owner);
    before.phase = BehaviorPhase::BeforeAnimation;
    scene.add_behavior(
        before,
        Restore {
            joints: joints.iter().map(|joint| joint.node).collect(),
            admission: admission.clone(),
        },
    )?;
    let after_id = if globals.is_some() {
        format!("menilla-global-sequences-{owner:?}")
    } else {
        format!("wow-palette-facing-{owner:?}")
    };
    let mut after = BehaviorMetadata::new(after_id);
    after.owner = BehaviorOwner::Node(owner);
    after.phase = BehaviorPhase::AfterAnimation;
    let count = joints.len();
    scene.add_behavior(
        after,
        Face {
            camera,
            joints,
            admission,
            globals,
        },
    )?;
    Ok(count)
}

pub(super) fn installed_camera(scene: &Scene, owner: NodeHandle) -> Option<CameraFrame> {
    let id = format!("wow-palette-facing-{owner:?}");
    let global_id = format!("menilla-global-sequences-{owner:?}");
    scene
        .behavior_instances()
        .filter(|b| b.metadata().id == id || b.metadata().id == global_id)
        .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Face>())
        .find(|face| !face.joints.is_empty())
        .map(|face| face.camera)
}

pub(super) fn release_map_facing(scene: &mut Scene, owner: NodeHandle) {
    if let Some(face) = scene.behavior_mut::<Face>(&format!("menilla-global-sequences-{owner:?}")) {
        face.joints.clear();
    }
}

struct Restore {
    joints: Vec<NodeHandle>,
    admission: Option<InstanceAdmission>,
}
impl SceneLogic for Restore {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        if self.admission.as_ref().is_some_and(|a| !a.pose_admitted()) {
            return Ok(());
        }
        for &joint in &self.joints {
            context.set_local_affine_override(joint, None);
        }
        Ok(())
    }
}
struct Face {
    camera: CameraFrame,
    joints: Vec<Joint>,
    admission: Option<InstanceAdmission>,
    globals: Option<GlobalChannels>,
}
impl SceneLogic for Face {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        if self.admission.as_ref().is_some_and(|a| !a.pose_admitted()) {
            return Ok(());
        }
        if let Some(globals) = &self.globals {
            globals.apply(context);
            if self.joints.is_empty() {
                return Ok(());
            }
        }
        let camera = match self.camera {
            CameraFrame::Fixed(frame) => frame,
            CameraFrame::Node(node) => match context.world_transform(node) {
                Some(frame) => frame,
                None => return Ok(()),
            },
        };
        for joint in &self.joints {
            let Some(parent) = context.world_transform(joint.parent) else {
                continue;
            };
            let Some(root) = context.world_transform(joint.root) else {
                continue;
            };
            let Some(node) = context.scene().node(joint.node) else {
                continue;
            };
            let local = Affine3A::from_scale_rotation_translation(
                node.transform.scale,
                node.transform.rotation,
                node.transform.position,
            );
            if parent.matrix3.determinant().abs() < 1e-12 {
                continue;
            }
            let world = joint_world(
                parent, root, local, joint.bind, joint.arm, joint.kind, camera,
            );
            if world.is_finite() {
                context.set_local_affine_override(joint.node, Some(parent.inverse() * world));
            }
        }
        Ok(())
    }
}

fn joint_world(
    parent: Affine3A,
    root: Affine3A,
    local: Affine3A,
    bind: Vec3,
    arm: Option<ParentArm>,
    kind: Option<BillboardKind>,
    camera: Affine3A,
) -> Affine3A {
    let world = arm.map_or(parent, |arm| parent_arm_matrix(arm, parent, root, bind)) * local;
    let Some(kind) = kind else {
        return world;
    };
    let (scale, kept, position) = world.to_scale_rotation_translation();
    let view = camera.to_scale_rotation_translation().1;
    Affine3A::from_scale_rotation_translation(
        scale,
        billboard_basis(kind, kept, view * -Vec3::Z, view * Vec3::X, view * Vec3::Y),
        position,
    )
}

/// Source flags & 0x7 rewrite the parent before the billboard switch. The
/// pivot-preserving tail keeps parent motion while replacing only its basis.
fn parent_arm_matrix(arm: ParentArm, parent: Affine3A, root: Affine3A, pivot: Vec3) -> Affine3A {
    const UNIT_EPS: f32 = 1.0 / (1 << 22) as f32;
    const RATIO_EPS: f32 = 1e-5;
    let (p, r) = (parent.matrix3, root.matrix3);
    let per_axis = |f: &dyn Fn(usize) -> Vec3A| Mat3A::from_cols(f(0), f(1), f(2));
    let matrix3 = match arm.basis {
        ParentBasis::Keep => p,
        ParentBasis::UnitNormalize => per_axis(&|k| {
            let len = p.col(k).length();
            if len > UNIT_EPS {
                p.col(k) / len
            } else {
                p.col(k)
            }
        }),
        ParentBasis::RootDirection => per_axis(&|k| {
            let rl2 = r.col(k).length_squared();
            r.col(k)
                * if rl2 <= RATIO_EPS {
                    1.
                } else {
                    p.col(k).length() / rl2.sqrt()
                }
        }),
        ParentBasis::RootBasis => r,
    };
    Affine3A {
        matrix3,
        translation: if arm.ignore_translate {
            root.translation
        } else {
            parent.transform_point3a(pivot.into()) - matrix3 * Vec3A::from(pivot)
        },
    }
}
