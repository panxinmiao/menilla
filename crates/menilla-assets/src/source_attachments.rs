//! Source M2 attachment lookup and spell-effect anchor selection on actual Myth joints.
//! Pinned benilla entities/attach and entities/spell_fx; Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use benilla_formats::Skeleton;
use myth::prelude::*;
use std::collections::BTreeMap;

pub type AttachmentPoints = BTreeMap<u16, (usize, [f32; 3])>;
pub type MarkerPoints = BTreeMap<[u8; 4], (usize, [f32; 3])>;

/// Call-site-specific source endpoint laws. A chain's attachment34 fallback is
/// deliberately independent of the missile/spell attachment15/19 cascade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Spell(u16),
    MissileLaunch,
    MissileTarget(Option<u16>),
    ChainCaster,
    ChainTarget(Option<u16>),
    Base,
    /// Source overhead attachment18 (29 while mounted), then actual model bbox.
    NamePoint {
        mounted: bool,
    },
}

#[derive(Default)]
pub struct SourceEndpoints {
    pub attachments: AttachmentPoints,
    pub markers: MarkerPoints,
    pub model_height: f32,
}
impl SourceEndpoints {
    pub fn read(bytes: &[u8], skeleton: &Skeleton) -> Result<Self> {
        let bounds = benilla_formats::parse_m2_bounds(bytes)?;
        Ok(Self {
            attachments: read(bytes, skeleton)?,
            markers: markers(&benilla_formats::parse_m2_event_markers(bytes)?, skeleton),
            model_height: (bounds.bbox_max[2] - bounds.bbox_min[2]).max(0.),
        })
    }

    /// Reuse complete facts from the existing source-model preparation owner.
    /// Unknown/partial metadata must run the original reader, never become empty facts.
    pub fn from_prepared_or_else(
        source: Option<&crate::ModelSourceInfo>,
        skeleton: &Skeleton,
        fallback: impl FnOnce() -> Result<Self>,
    ) -> Result<Self> {
        if let Some((source, attachments, bounds)) = source.and_then(|source| {
            Some((
                source,
                source.attachments.as_deref()?,
                source.bounds.as_ref()?,
            ))
        }) {
            return Ok(Self {
                attachments: attachment_points(attachments, skeleton),
                markers: markers(&source.markers, skeleton),
                model_height: (bounds.bbox_max[2] - bounds.bbox_min[2]).max(0.),
            });
        }
        fallback()
    }

    pub fn sample(
        &self,
        scene: &Scene,
        root: NodeHandle,
        request: Endpoint,
    ) -> Option<AttachmentFrame> {
        endpoint(
            scene,
            root,
            Some(&self.attachments),
            Some(&self.markers),
            self.model_height,
            request,
        )
    }
}

pub fn markers(raw: &[benilla_formats::EventMarker], skeleton: &Skeleton) -> MarkerPoints {
    let mut points = MarkerPoints::new();
    for marker in raw {
        let Some(bone) = skeleton.bones.get(usize::from(marker.bone)) else {
            continue;
        };
        let offset = Vec3::from_array(marker.position) - Vec3::from_array(bone.pivot);
        points.entry(marker.ident).or_insert((
            usize::from(marker.bone),
            crate::wow_to_myth(offset.to_array()).to_array(),
        ));
    }
    points
}

pub fn read(bytes: &[u8], skeleton: &Skeleton) -> Result<AttachmentPoints> {
    Ok(attachment_points(
        &benilla_formats::parse_m2_attachments(bytes)?,
        skeleton,
    ))
}

fn attachment_points(
    raw: &[benilla_formats::M2Attachment],
    skeleton: &Skeleton,
) -> AttachmentPoints {
    raw.iter()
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
        .collect()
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
    sample_candidates(scene, root, points, [requested, 0x0f, 0x13])
}

/// Select the first authored candidate before sampling its live bone. Failed
/// bone resolution falls back to the unit root, never to a different candidate.
pub fn sample_candidates(
    scene: &Scene,
    root: NodeHandle,
    points: Option<&AttachmentPoints>,
    candidates: impl IntoIterator<Item = u16>,
) -> Option<AttachmentFrame> {
    let selected = points.and_then(|points| {
        candidates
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

/// Pinned missile.rs/chain_beam.rs spatial endpoints on the actual owner pose.
/// Marker positions are independent of their animation trigger timestamps.
pub fn endpoint(
    scene: &Scene,
    root: NodeHandle,
    points: Option<&AttachmentPoints>,
    markers: Option<&MarkerPoints>,
    model_height: f32,
    request: Endpoint,
) -> Option<AttachmentFrame> {
    match request {
        Endpoint::Spell(tag) => sample(scene, root, points, tag),
        Endpoint::MissileTarget(tag) => {
            sample_candidates(scene, root, points, tag.into_iter().chain([0x0f, 0x13]))
        }
        Endpoint::ChainTarget(tag) => {
            sample_candidates(scene, root, points, tag.into_iter().chain([34]))
        }
        Endpoint::MissileLaunch | Endpoint::ChainCaster => {
            let candidates: &[[u8; 4]] = if request == Endpoint::ChainCaster {
                &[*b"$CSL"]
            } else {
                &[*b"$CSL", *b"$CSR", *b"$CST"]
            };
            let point = markers.and_then(|markers| {
                let &(bone, offset) = candidates.iter().find_map(|id| markers.get(id))?;
                bone_point(scene, root, bone, offset)
            });
            let base = Mat4::from(*scene.node(root)?.world_matrix());
            let fallback = || {
                let (scale, _, translation) = base.to_scale_rotation_translation();
                translation + Vec3::Y * (scale.y * model_height * 0.75)
            };
            Some(AttachmentFrame {
                matrix: Mat4::from_translation(point.unwrap_or_else(|| {
                    if request == Endpoint::ChainCaster {
                        fallback()
                    } else {
                        base.w_axis.truncate()
                    }
                })),
                tag: None,
            })
        }
        Endpoint::NamePoint { mounted } => {
            let selected = points.and_then(|points| {
                let tag = if mounted && points.contains_key(&29) {
                    29
                } else {
                    18
                };
                points.get(&tag).map(|&(bone, offset)| (tag, bone, offset))
            });
            if let Some((tag, bone, offset)) = selected {
                if let Some(point) = bone_point(scene, root, bone, offset) {
                    return Some(AttachmentFrame {
                        matrix: Mat4::from_translation(point),
                        tag: Some(tag),
                    });
                }
            }
            let base = Mat4::from(*scene.node(root)?.world_matrix());
            let (scale, _, feet) = base.to_scale_rotation_translation();
            Some(AttachmentFrame {
                matrix: Mat4::from_translation(feet + Vec3::Y * (scale.y * model_height * 1.25)),
                tag: None,
            })
        }
        Endpoint::Base => sample_candidates(scene, root, points, []),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myth::animation::{AnimationMixer, Rig};

    fn posed_scene() -> (Scene, NodeHandle, NodeHandle) {
        let mut scene = Scene::new();
        let root = scene.add_node(Node::new());
        let bone = scene.add_node(Node::new());
        scene.attach(bone, root);
        scene.set_name(bone, "m2_bone_0");
        scene
            .edit_node(root)
            .set_position(10., 2., 3.)
            .set_scale(2.);
        scene.edit_node(bone).set_position(1., 0., 0.);
        scene.update_matrix_world();
        let mut mixer = AnimationMixer::new();
        mixer.set_rig(Rig {
            bones: vec![bone],
            bone_paths: vec![vec!["m2_bone_0".into()]],
        });
        scene.animation_mixers.insert(root, mixer);
        (scene, root, bone)
    }

    #[test]
    fn chains_use_their_own_tag_and_marker_laws_on_the_live_pose() {
        let (scene, root, _) = posed_scene();
        let anchors = SourceEndpoints {
            attachments: BTreeMap::from([(15, (0, [0., 1., 0.])), (34, (0, [0., 3., 0.]))]),
            markers: BTreeMap::from([(*b"$CSL", (0, [2., 0., 0.]))]),
            model_height: 4.,
        };
        let point = |request| {
            anchors
                .sample(&scene, root, request)
                .unwrap()
                .matrix
                .w_axis
                .truncate()
        };
        assert_eq!(
            point(Endpoint::MissileTarget(Some(999))),
            Vec3::new(12., 4., 3.)
        );
        assert_eq!(
            point(Endpoint::ChainTarget(Some(999))),
            Vec3::new(12., 8., 3.)
        );
        assert_eq!(point(Endpoint::ChainCaster), Vec3::new(16., 2., 3.));
        assert_eq!(point(Endpoint::MissileLaunch), Vec3::new(16., 2., 3.));
        let without_marker = SourceEndpoints {
            markers: BTreeMap::new(),
            ..anchors
        };
        assert_eq!(
            without_marker
                .sample(&scene, root, Endpoint::ChainCaster)
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(10., 8., 3.)
        );
        assert_eq!(
            without_marker
                .sample(&scene, root, Endpoint::MissileLaunch)
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(10., 2., 3.)
        );
        // The source namepoint has no spell attachment15/19 or root fallback:
        // exact18/29 use the live pose; unavailable points use actual scaled bbox.
        let namepoints = SourceEndpoints {
            attachments: BTreeMap::from([(18, (0, [0., 4., 0.])), (29, (0, [0., 6., 0.]))]),
            ..without_marker
        };
        let point = |mounted| {
            namepoints
                .sample(&scene, root, Endpoint::NamePoint { mounted })
                .unwrap()
                .matrix
                .w_axis
                .truncate()
        };
        assert_eq!(point(false), Vec3::new(12., 10., 3.));
        assert_eq!(point(true), Vec3::new(12., 14., 3.));
        let missing_bone = SourceEndpoints {
            attachments: BTreeMap::from([(18, (99, [0., 0., 0.]))]),
            ..namepoints
        };
        assert_eq!(
            missing_bone
                .sample(&scene, root, Endpoint::NamePoint { mounted: false })
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(10., 12., 3.)
        );
    }

    fn prepared_source() -> (crate::ModelSourceInfo, Skeleton) {
        use benilla_formats::{M2Attachment, M2Bounds, SkeletonBone};
        let skeleton = Skeleton {
            bones: vec![SkeletonBone {
                parent: -1,
                pivot: [3., 5., 7.],
                key_bone: -1,
                billboard: None,
                parent_arm: None,
            }],
        };
        let source = crate::ModelSourceInfo {
            bounds: Some(M2Bounds {
                sphere_radius: 4.,
                bbox_min: [0.; 3],
                bbox_max: [1., 1., 4.],
                vert_max_from_origin: 4.,
                ring_footprint: 1.,
                pivot_z: None,
                stand_box_z: 4.,
                swim_pivot_drop: 0.,
            }),
            markers: vec![benilla_formats::EventMarker {
                ident: *b"$CSL",
                bone: 0,
                position: [3., 3., 7.],
            }],
            attachments: Some(
                vec![
                    M2Attachment {
                        id: 15,
                        bone: 0,
                        position: [3., 5., 8.],
                    },
                    M2Attachment {
                        id: 34,
                        bone: 0,
                        position: [3., 5., 10.],
                    },
                ]
                .into(),
            ),
            ..Default::default()
        };
        (source, skeleton)
    }

    #[test]
    fn prepared_endpoints_follow_the_live_scene_when_source_read_is_unavailable() {
        let (mut scene, root, bone) = posed_scene();
        let (source, skeleton) = prepared_source();
        let endpoints = SourceEndpoints::from_prepared_or_else(Some(&source), &skeleton, || {
            anyhow::bail!("source archive unavailable")
        })
        .unwrap();
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::MissileTarget(Some(999)))
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(12., 4., 3.)
        );
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::ChainTarget(Some(999)))
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(12., 8., 3.)
        );
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::MissileLaunch)
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(16., 2., 3.)
        );
        scene.edit_node(bone).set_position(2., 0., 0.);
        scene.update_matrix_world();
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::MissileLaunch)
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(18., 2., 3.),
            "prepared facts never freeze the pose"
        );
        let mut empty = source;
        empty.attachments = Some(Vec::new().into());
        empty.markers.clear();
        let endpoints = SourceEndpoints::from_prepared_or_else(Some(&empty), &skeleton, || {
            anyhow::bail!("known empty tables still do not reopen the archive")
        })
        .unwrap();
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::Spell(15))
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(10., 2., 3.)
        );
        assert_eq!(
            endpoints
                .sample(&scene, root, Endpoint::ChainCaster)
                .unwrap()
                .matrix
                .w_axis
                .truncate(),
            Vec3::new(10., 8., 3.)
        );
    }

    #[test]
    fn legacy_and_partial_preparation_keep_the_real_fallback_and_its_error() {
        let (scene, root, _) = posed_scene();
        let (source, skeleton) = prepared_source();
        let mut wire = serde_json::to_value(&source).unwrap();
        wire.as_object_mut().unwrap().remove("attachments");
        let legacy: crate::ModelSourceInfo = serde_json::from_value(wire).unwrap();
        let mut partial = source;
        partial.bounds = None;
        for source in [None, Some(&legacy), Some(&partial)] {
            let mut reads = 0;
            let endpoints = SourceEndpoints::from_prepared_or_else(source, &skeleton, || {
                reads += 1;
                Ok(SourceEndpoints {
                    attachments: BTreeMap::from([(15, (0, [0., 1., 0.]))]),
                    ..Default::default()
                })
            })
            .unwrap();
            assert_eq!(reads, 1);
            assert_eq!(
                endpoints
                    .sample(&scene, root, Endpoint::Spell(15))
                    .unwrap()
                    .matrix
                    .w_axis
                    .truncate(),
                Vec3::new(12., 4., 3.)
            );
            assert!(
                SourceEndpoints::from_prepared_or_else(source, &skeleton, || anyhow::bail!(
                    "archive read failed"
                ))
                .err()
                .unwrap()
                .to_string()
                .contains("archive read failed")
            );
        }
        // Base consumes only the root matrix, with no rig, marker, bbox or source facts.
        let base = endpoint(&scene, root, None, None, 0., Endpoint::Base).unwrap();
        assert_eq!(
            base.matrix,
            Mat4::from(*scene.node(root).unwrap().world_matrix())
        );
    }
}
