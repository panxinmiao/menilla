//! Publish source model-space bones through the hierarchy actually imported by Myth.
use super::{math, matrix_error};
use myth::prelude::*;

struct Joint {
    node: NodeHandle,
    parent_slot: Option<usize>,
    source_local: bool,
    previous_rotation: Quat,
    // Regular affine decomposition depends only on the matrix. A collapsed axis
    // can depend on the previous rotation and must be evaluated on every write.
    previous_local: Option<(Mat4, Vec3)>,
}

impl Joint {
    fn decompose(&mut self, local: Mat4) -> Option<(Vec3, Quat, Vec3)> {
        if let Some((_, scale)) = self
            .previous_local
            .as_ref()
            .filter(|(last, _)| bytemuck::bytes_of(last) == bytemuck::bytes_of(&local))
        {
            return Some((*scale, self.previous_rotation, local.w_axis.truncate()));
        }
        let (scale, rotation, position) = math::decompose_safe(local, self.previous_rotation);
        if !(scale.is_finite() && rotation.is_finite() && position.is_finite()) {
            return None;
        }
        self.previous_rotation = rotation;
        self.previous_local = (scale.abs().min_element() > 1e-8).then_some((local, scale));
        Some((scale, rotation, position))
    }
}

pub(super) struct ImportedPose {
    joints: Vec<Joint>,
    inverses: Vec<ParentInverse>,
}

struct ParentInverse {
    index: usize,
    matrix: Mat4,
    needed_with_source_locals: bool,
}

impl ImportedPose {
    pub(super) fn new(
        nodes: Vec<NodeHandle>,
        parents: Vec<Option<usize>>,
        skeleton: &benilla_formats::Skeleton,
    ) -> Self {
        let mut inverses = Vec::new();
        let mut slots = vec![None; nodes.len()];
        let joints = nodes
            .into_iter()
            .zip(parents)
            .enumerate()
            .map(|(i, (node, parent))| {
                let source_local = skeleton.bones.get(i).is_some_and(|bone| {
                    parent.is_some()
                        && parent == usize::try_from(bone.parent).ok()
                        && bone.parent_arm.is_none()
                        && bone.billboard.is_none()
                });
                let parent_slot = parent.map(|parent| {
                    let slot = *slots[parent].get_or_insert_with(|| {
                        let slot = inverses.len();
                        inverses.push(ParentInverse {
                            index: parent,
                            matrix: Mat4::IDENTITY,
                            needed_with_source_locals: false,
                        });
                        slot
                    });
                    inverses[slot].needed_with_source_locals |= !source_local;
                    slot
                });
                Joint {
                    node,
                    parent_slot,
                    source_local,
                    previous_rotation: Quat::IDENTITY,
                    previous_local: None,
                }
            })
            .collect();
        Self { joints, inverses }
    }

    pub(super) fn publish(
        &mut self,
        scene: &mut Scene,
        models: &[Mat4],
        source_locals: Option<&[Mat4]>,
        audit: bool,
        trs_error: &mut f32,
    ) -> Result<(), usize> {
        // Siblings need the same inverse, including when the source replaces
        // the parent's basis or applies camera facing.
        for parent in &mut self.inverses {
            if source_locals.is_none() || parent.needed_with_source_locals {
                parent.matrix = models[parent.index].inverse();
            }
        }
        let c = math::basis();
        let ci = c.inverse();
        for (i, (joint, model)) in self.joints.iter_mut().zip(models).enumerate() {
            // Unmodified source parent frames already have their exact local. Inverting
            // a moving parent recreates noise in otherwise constant child transforms.
            let raw = match (joint.source_local, source_locals, joint.parent_slot) {
                (true, Some(locals), _) => locals[i],
                (_, _, Some(p)) => self.inverses[p].matrix * *model,
                (_, _, None) => *model,
            };
            let local = c * raw * ci;
            let (scale, rotation, position) = joint.decompose(local).ok_or(i)?;
            if audit {
                *trs_error = trs_error.max(matrix_error(
                    local,
                    Mat4::from_scale_rotation_translation(scale, rotation, position),
                ));
            }
            // Retain editable TRS alongside the affine used by skinning and children.
            scene.edit_node_transform(joint.node, |t| {
                t.position = position;
                t.rotation = rotation;
                t.scale = scale;
            });
            scene.set_node_local_affine_override(joint.node, Some(Affine3A::from_mat4(local)));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn reconstruct_all_locals_for_test(scene: &mut Scene, root: NodeHandle) {
    let pose = &mut scene
        .behavior_mut::<super::PoseBehavior>(&format!("wow-actor-pose-{root:?}"))
        .expect("installed source pose")
        .imported;
    assert!(pose.joints.iter().any(|joint| joint.source_local));
    for joint in &mut pose.joints {
        joint.source_local = false;
    }
    for parent in &mut pose.inverses {
        parent.needed_with_source_locals = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_parents_preserve_authored_child_locals_and_adjusted_frames() {
        use benilla_formats::{BillboardKind, Skeleton, SkeletonBone};
        let bone = |parent| SkeletonBone {
            parent,
            key_bone: -1,
            pivot: [0.; 3],
            billboard: None,
            parent_arm: None,
        };
        let mut skeleton = Skeleton {
            bones: vec![bone(-1), bone(0), bone(0), bone(1), bone(0)],
        };
        skeleton.bones[2].billboard = Some(BillboardKind::Spherical);
        skeleton.bones[4].parent_arm = benilla_formats::ParentArm::from_bone_flags(4);
        let parents = [None, Some(0), Some(0), Some(0), Some(0)];
        let mut scene = Scene::new();
        let nodes: Vec<_> = parents
            .iter()
            .map(|_| scene.add_node(Node::new()))
            .collect();
        scene.push_root_node(nodes[0]);
        for child in 1..nodes.len() {
            scene.attach(nodes[child], nodes[0]);
        }
        let mut pose = ImportedPose::new(nodes.clone(), parents.to_vec(), &skeleton);
        assert_eq!(
            pose.joints
                .iter()
                .map(|j| j.source_local)
                .collect::<Vec<_>>(),
            [false, true, false, false, false]
        );
        let basis = math::basis();
        let ci = basis.inverse();
        let child_local = Mat4::from_translation(Vec3::new(0.31, 0.72, -0.55));
        let plain_affine = Affine3A::from_mat4(basis * child_local * ci);
        let mut unchanged_control = None;
        let mut drifted = false;
        for frame in 0..8 {
            let parent = Mat4::from_scale_rotation_translation(
                Vec3::new(1.7, -0.8, 0.6),
                Quat::from_rotation_y(frame as f32 * 0.241),
                Vec3::Y,
            );
            let faced = Mat4::from_translation(Vec3::X);
            let nested = parent * child_local * child_local;
            let models = [parent, parent * child_local, faced, nested, faced];
            let source_locals = [parent, child_local, child_local, child_local, child_local];
            let old = Affine3A::from_mat4(basis * (parent.inverse() * models[1]) * ci);
            drifted |= unchanged_control.is_some_and(|p| p != old);
            unchanged_control = Some(old);
            // A second owner may write editable TRS even when the source sample is constant.
            if frame == 4 {
                scene.edit_node_transform(nodes[1], |t| t.position = Vec3::splat(12.));
            }
            pose.publish(&mut scene, &models, Some(&source_locals), false, &mut 0.)
                .unwrap();
            let actual = |i: usize| {
                scene
                    .node(nodes[i])
                    .unwrap()
                    .transform
                    .local_affine_override()
            };
            assert_eq!(actual(1), Some(plain_affine));
            assert_eq!(
                scene.node(nodes[1]).unwrap().transform.position,
                plain_affine.translation.into()
            );
            for i in [2, 3, 4] {
                assert_eq!(
                    actual(i),
                    Some(Affine3A::from_mat4(
                        basis * (parent.inverse() * models[i]) * ci
                    ))
                );
            }
        }
        assert!(drifted);
    }

    #[test]
    fn retained_joint_outputs_match_individual_parent_inverses_and_decomposition() {
        let parents = vec![None, Some(0), Some(0), Some(1), None];
        let mut scene = Scene::new();
        let nodes: Vec<_> = parents
            .iter()
            .map(|_| scene.add_node(Node::new()))
            .collect();
        for (i, parent) in parents.iter().enumerate() {
            if let Some(p) = parent {
                scene.attach(nodes[i], nodes[*p]);
            }
        }
        let mut pose = ImportedPose::new(nodes.clone(), parents.clone(), &Default::default());
        assert_eq!(pose.inverses.len(), 2);
        let c = math::basis();
        let ci = c.inverse();
        let mut previous = vec![Quat::IDENTITY; nodes.len()];
        // Source model matrices after twist and billboard facing may mix rotated
        // nonuniform/negative parent scale with child axes, introducing shear.
        for angle in [0.5, 0.5, -0.23] {
            let root = Mat4::from_scale_rotation_translation(
                Vec3::new(-2., 0.8, 1.5),
                Quat::from_rotation_z(0.27),
                Vec3::Y,
            );
            let child = root * Mat4::from_rotation_y(0.38);
            let facing = Mat4::from_scale_rotation_translation(
                Vec3::new(1., 1.4, 0.7),
                Quat::from_rotation_x(angle),
                Vec3::new(3., 1., 0.5),
            );
            let models = [
                root,
                child,
                facing,
                child * Mat4::from_translation(Vec3::X),
                Mat4::from_scale_rotation_translation(
                    Vec3::new(0., 1., 0.),
                    Quat::from_rotation_y(angle),
                    Vec3::Z,
                ),
            ];
            // Other scene writers may have edited TRS, including when samples repeat.
            scene.edit_node_transform(nodes[1], |t| t.position = Vec3::splat(100.));
            let mut error = 0.;
            pose.publish(&mut scene, &models, None, true, &mut error)
                .unwrap();
            scene.prepare_render();
            let mut worlds = vec![];
            for (i, &model) in models.iter().enumerate() {
                let local = c * parents[i].map_or(model, |p| models[p].inverse() * model) * ci;
                let (scale, rotation, position) = math::decompose_safe(local, previous[i]);
                previous[i] = rotation;
                let t = &scene.node(nodes[i]).unwrap().transform;
                assert_eq!(t.scale, scale);
                assert_eq!(t.rotation, rotation);
                assert_eq!(t.position, position);
                let affine = Affine3A::from_mat4(local);
                assert_eq!(t.local_affine_override(), Some(affine));
                let world = parents[i].map_or(affine, |p| worlds[p] * affine);
                assert_eq!(scene.world_transform(nodes[i]), Some(world));
                worlds.push(world);
            }
            assert!(
                error > 0.,
                "exact shear should differ from its editable TRS"
            );
        }
    }
}
