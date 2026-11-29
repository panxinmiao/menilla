//! Publish source model-space bones through the hierarchy actually imported by Myth.
use super::{math, matrix_error};
use myth::prelude::*;

struct Joint {
    node: NodeHandle,
    parent_slot: Option<usize>,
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
    inverses: Vec<(usize, Mat4)>,
}

impl ImportedPose {
    pub(super) fn new(nodes: Vec<NodeHandle>, parents: Vec<Option<usize>>) -> Self {
        let mut inverses = Vec::new();
        let mut slots = vec![None; nodes.len()];
        let joints = nodes
            .into_iter()
            .zip(parents)
            .map(|(node, parent)| {
                let parent_slot = parent.map(|parent| {
                    *slots[parent].get_or_insert_with(|| {
                        let slot = inverses.len();
                        inverses.push((parent, Mat4::IDENTITY));
                        slot
                    })
                });
                Joint {
                    node,
                    parent_slot,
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
        audit: bool,
        trs_error: &mut f32,
    ) -> Result<(), usize> {
        // Siblings need the same inverse, including when the source replaces
        // the parent's basis or applies camera facing.
        for (parent, inverse) in &mut self.inverses {
            *inverse = models[*parent].inverse();
        }
        let c = math::basis();
        let ci = c.inverse();
        for (i, (joint, model)) in self.joints.iter_mut().zip(models).enumerate() {
            let raw = joint
                .parent_slot
                .map_or(*model, |p| self.inverses[p].1 * *model);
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
mod tests {
    use super::*;

    #[test]
    fn retained_joint_outputs_match_individual_parent_inverses_and_decomposition() {
        let parents = vec![None, Some(0), Some(0), Some(1), None];
        let mut scene = Scene::new();
        let nodes: Vec<_> = parents.iter().map(|_| scene.add_node(Node::new())).collect();
        for (i, parent) in parents.iter().enumerate() {
            if let Some(p) = parent {
                scene.attach(nodes[i], nodes[*p]);
            }
        }
        let mut pose = ImportedPose::new(nodes.clone(), parents.clone());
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
            pose.publish(&mut scene, &models, true, &mut error).unwrap();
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
