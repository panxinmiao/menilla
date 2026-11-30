//! Source M2 cards and welded skin palettes face the current camera.
//! Facing law adapted from pinned benilla-world/src/billboard.rs::billboard_basis.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! Cards are detached from skinning by the native builder and keep a source bone
//! handle. This does not rotate the actor body or introduce another animation clock.
use crate::model_runtime::{GlobalChannels, InstanceAdmission};
use anyhow::{Context, Result};
use benilla_formats::BillboardKind;
use myth::prelude::*;
use myth::scene::{
    BehaviorContext, BehaviorMetadata, BehaviorOwner, BehaviorPhase, BehaviorResult,
};
#[path = "billboard_palette.rs"]
mod palette;

#[derive(Clone, Copy)]
pub enum CameraFrame {
    Node(NodeHandle),
    Fixed(Affine3A),
}

impl CameraFrame {
    pub fn world(self, scene: &Scene) -> Option<Affine3A> {
        match self {
            Self::Node(node) => scene.world_transform(node),
            Self::Fixed(frame) => Some(frame),
        }
    }
}

pub fn installed_camera(scene: &Scene, root: NodeHandle) -> Option<CameraFrame> {
    palette::installed_camera(scene, root).or_else(|| {
        let id = format!("wow-billboards-{root:?}");
        scene
            .behavior_instances()
            .find(|b| b.metadata().id == id)
            .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<FaceCards>())
            .map(|face| face.camera)
    })
}

struct Card {
    node: NodeHandle,
    parent: NodeHandle,
    bone: NodeHandle,
    kind: BillboardKind,
}

/// Call once after instantiating an actor prefab. Models without cards are a no-op.
pub fn attach(scene: &mut Scene, root: NodeHandle, camera: NodeHandle) -> Result<usize> {
    attach_inner(scene, root, CameraFrame::Node(camera), None, None)
}
pub(crate) fn attach_runtime(
    scene: &mut Scene,
    root: NodeHandle,
    camera: NodeHandle,
    admission: Option<InstanceAdmission>,
    globals: Option<GlobalChannels>,
) -> Result<usize> {
    attach_inner(scene, root, CameraFrame::Node(camera), admission, globals)
}

/// Portrait cameras do not own a scene node; pass the same world frame used by
/// Camera::update_view_projection so offscreen cards use the portrait's camera.
pub fn attach_fixed(scene: &mut Scene, root: NodeHandle, camera_world: Affine3A) -> Result<usize> {
    attach_inner(scene, root, CameraFrame::Fixed(camera_world), None, None)
}

/// A source pose mixer already evaluates parent-frame flags after torso
/// blending. Transfer this rig's palette ownership instead of applying the
/// same flags twice. Camera-facing cards remain independently installed.
pub fn claim_source_pose_palette(scene: &mut Scene, root: NodeHandle) -> Result<()> {
    claim_source_pose_palette_with_admission(scene, root, None)
}
/// Native world rigs share the source park verdict with surviving item/card
/// palettes. Legacy/offscreen hosts retain the unbound admission API above.
pub fn claim_source_pose_palette_with_admission(
    scene: &mut Scene,
    root: NodeHandle,
    admission: Option<InstanceAdmission>,
) -> Result<()> {
    let camera = installed_camera(scene, root);
    // A pose claim leaves the map owner's globals in their original update slot.
    palette::release_map_facing(scene, root);
    scene.remove_behavior(&format!("wow-palette-source-{root:?}"));
    scene.remove_behavior(&format!("wow-palette-facing-{root:?}"));
    // If installed before the torso mixer, reinstall surviving equipment/card
    // writers after it. Otherwise a camera-facing item uses last frame's hand.
    if let Some(camera) = camera {
        scene.remove_behavior(&format!("wow-billboards-{root:?}"));
        attach_inner(scene, root, camera, admission, None)?;
    }
    Ok(())
}

fn attach_inner(
    scene: &mut Scene,
    root: NodeHandle,
    camera: CameraFrame,
    admission: Option<InstanceAdmission>,
    globals: Option<GlobalChannels>,
) -> Result<usize> {
    // The torso mixer owns body palette writes, including facing. Pass it the
    // same live camera instead of installing a second writer for those bones.
    let mut pending = vec![root];
    let mut nodes = Vec::new();
    while let Some(node) = pending.pop() {
        if let Some(view) = scene.node(node) {
            pending.extend_from_slice(view.children());
            nodes.push(node);
        }
    }
    let mut cards = Vec::new();
    for &node in &nodes {
        let Some(name) = scene
            .name(node)
            .and_then(|name| name.strip_prefix("wow_billboard_"))
        else {
            continue;
        };
        let mut parts = name.split('_');
        let kind = match parts.next() {
            Some("Spherical") => BillboardKind::Spherical,
            Some("LockX") => BillboardKind::LockX,
            Some("LockY") => BillboardKind::LockY,
            Some("LockZ") => BillboardKind::LockZ,
            _ => anyhow::bail!("unknown source billboard kind in {name}"),
        };
        let index: usize = parts
            .next()
            .context("billboard source bone missing")?
            .parse()?;
        let bone_name = format!("m2_bone_{index}");
        let bone = nodes
            .iter()
            .copied()
            .find(|&node| scene.name(node) == Some(bone_name.as_str()))
            .context("billboard source bone not instantiated")?;
        let parent = scene
            .node(node)
            .and_then(|node| node.parent())
            .context("billboard model root missing")?;
        cards.push(Card {
            node,
            parent,
            bone,
            kind,
        });
    }
    let palette_count = palette::attach(scene, root, camera, &nodes, admission.clone(), globals)?;
    let count = cards.len();
    if count != 0 {
        let mut metadata = BehaviorMetadata::new(format!("wow-billboards-{root:?}"));
        metadata.owner = BehaviorOwner::Node(root);
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene.add_behavior(
            metadata,
            FaceCards {
                camera,
                cards,
                admission,
            },
        )?;
    }
    Ok(count + palette_count)
}

struct FaceCards {
    camera: CameraFrame,
    cards: Vec<Card>,
    admission: Option<InstanceAdmission>,
}

impl SceneLogic for FaceCards {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        if self.admission.as_ref().is_some_and(|a| !a.pose_admitted()) {
            return Ok(());
        }
        let camera = match self.camera {
            CameraFrame::Node(node) => match context.world_transform(node) {
                Some(frame) => frame,
                None => return Ok(()),
            },
            CameraFrame::Fixed(frame) => frame,
        };
        // Read via BehaviorContext: these matrices include this frame's animation
        // and camera edits, so moving actors never use a stale pivot or facing.
        for card in &self.cards {
            let Some(parent) = context.world_transform(card.parent) else {
                continue;
            };
            let Some(bone) = context.world_transform(card.bone) else {
                continue;
            };
            let Some((position, rotation, scale)) = local_card(parent, bone, camera, card.kind)
            else {
                continue;
            };
            context.edit_transform(card.node, |transform| {
                transform.position = position;
                transform.rotation = rotation;
                transform.scale = scale;
            });
        }
        Ok(())
    }
}

fn local_card(
    parent: Affine3A,
    bone: Affine3A,
    camera: Affine3A,
    kind: BillboardKind,
) -> Option<(Vec3, Quat, Vec3)> {
    let (scale, kept, position) = bone.to_scale_rotation_translation();
    if scale.min_element() <= 1e-8
        || !scale.is_finite()
        || parent.matrix3.determinant().abs() <= 1e-12
    {
        return None;
    }
    let (_, view, _) = camera.to_scale_rotation_translation();
    let facing = billboard_basis(kind, kept, view * -Vec3::Z, view * Vec3::X, view * Vec3::Y);
    let local =
        parent.inverse() * Affine3A::from_scale_rotation_translation(scale, facing, position);
    let (scale, rotation, position) = local.to_scale_rotation_translation();
    (scale.is_finite() && rotation.is_finite() && position.is_finite()).then_some((
        position,
        rotation.normalize(),
        scale,
    ))
}

pub fn billboard_basis(kind: BillboardKind, kept: Quat, fwd: Vec3, right: Vec3, up: Vec3) -> Quat {
    let (bx, by, bz) = match kind {
        BillboardKind::Spherical => (-fwd, right, up),
        BillboardKind::LockZ => {
            let bz = (kept * Vec3::Y).normalize_or(Vec3::Y);
            let by = fwd.cross(bz).try_normalize().unwrap_or(right);
            (by.cross(bz), by, bz)
        }
        BillboardKind::LockX => {
            let bx = (kept * -Vec3::Z).normalize_or(-fwd);
            let bz = fwd.cross(bx).try_normalize().unwrap_or(up);
            (bx, bz.cross(bx), bz)
        }
        BillboardKind::LockY => {
            let by = (kept * -Vec3::X).normalize_or(right);
            let bx = fwd.cross(by).try_normalize().unwrap_or(-fwd);
            (bx, by, bx.cross(by))
        }
    };
    Quat::from_mat3(&Mat3::from_cols(-by, bz, -bx)).normalize()
}
