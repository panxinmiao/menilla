//! Source M2 attachment lookup and spell-effect anchor selection on actual Myth joints.
//! Pinned benilla entities/attach and entities/spell_fx; Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use benilla_formats::Skeleton;
use myth::prelude::*;
use std::collections::BTreeMap;

pub type AttachmentPoints = BTreeMap<u16, (usize, [f32; 3])>;

pub fn read(bytes: &[u8], skeleton: &Skeleton) -> Result<AttachmentPoints> {
    Ok(benilla_formats::parse_m2_attachments(bytes)?
        .into_iter()
        .filter_map(|point| {
            let bone = skeleton.bones.get(usize::from(point.bone))?;
            let offset = Vec3::from_array(point.position) - Vec3::from_array(bone.pivot);
            Some((
                point.id,
                (
                    usize::from(point.bone),
                    crate::wow_to_myth(offset.to_array()).to_array(),
                ),
            ))
        })
        .collect())
}

/// Point on an actual sampled bone, with the offset already relative to its pivot.
pub fn bone_point(scene: &Scene, root: NodeHandle, index: usize, offset: [f32; 3]) -> Option<Vec3> {
    let name = format!("m2_bone_{index}");
    let bone = scene
        .animation_mixers
        .get(root)?
        .rig()
        .bones
        .iter()
        .copied()
        .find(|&node| scene.name(node) == Some(name.as_str()))?;
    Some(Mat4::from(*scene.node(bone)?.world_matrix()).transform_point3(Vec3::from_array(offset)))
}

/// Source EventFrame: a posed bone point, otherwise the authored model-space point.
pub fn event_point(
    scene: &Scene,
    root: NodeHandle,
    bone: u16,
    offset: [f32; 3],
    source_point: [f32; 3],
) -> Option<Vec3> {
    bone_point(scene, root, usize::from(bone), offset).or_else(|| {
        Some(
            Mat4::from(*scene.node(root)?.world_matrix())
                .transform_point3(Vec3::from_array(source_point)),
        )
    })
}

pub struct AttachmentFrame {
    pub matrix: Mat4,
    /// None is the unit root. A different tag is an authored fallback attachment.
    pub tag: Option<u16>,
}

/// CMissile cascade: choose the first authored tag, then resolve its live bone.
/// An unavailable selected bone falls back to the unit root, as attach_spell_fx does.
pub fn sample(
    scene: &Scene,
    root: NodeHandle,
    points: Option<&AttachmentPoints>,
    requested: u16,
) -> Option<AttachmentFrame> {
    let selected = points.and_then(|points| {
        [requested, 0x0f, 0x13]
            .into_iter()
            .find_map(|tag| points.get(&tag).map(|&(bone, offset)| (tag, bone, offset)))
    });
    if let Some((tag, index, offset)) = selected {
        let name = format!("m2_bone_{index}");
        if let Some(bone) = scene
            .animation_mixers
            .get(root)
            .and_then(|mixer| {
                mixer
                    .rig()
                    .bones
                    .iter()
                    .copied()
                    .find(|&node| scene.name(node) == Some(name.as_str()))
            })
            .and_then(|bone| scene.node(bone))
        {
            return Some(AttachmentFrame {
                matrix: Mat4::from(*bone.world_matrix())
                    * Mat4::from_translation(Vec3::from_array(offset)),
                tag: Some(tag),
            });
        }
    }
    Some(AttachmentFrame {
        matrix: Mat4::from(*scene.node(root)?.world_matrix()),
        tag: None,
    })
}
