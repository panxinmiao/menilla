//! Fixed benilla entities/conform.rs: source up-vector smoothing and carrier.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{ensure, Context, Result};
use myth::prelude::*;

const WALKABLE_Y: f32 = 0.0175;
const FREEZE_Y: f32 = 0.3572;
const DECAY: f32 = 0.0018;

fn tilt_target(sampled: Option<Vec3>) -> Option<Vec3> {
    match sampled {
        Some(n) if n.y < WALKABLE_Y => Some(Vec3::Y),
        Some(n) if n.y < FREEZE_Y => None,
        Some(n) => Some(n),
        None => Some(Vec3::Y),
    }
}
fn conform_rotation(mode: u8, n: Vec3) -> Quat {
    match mode {
        1 => Quat::from_rotation_x(n.z.atan2(n.y)),
        3 => {
            let up = n.normalize_or_zero();
            let left = up.cross(Vec3::NEG_Z);
            if up == Vec3::ZERO || left.length_squared() < 1e-6 {
                return Quat::IDENTITY;
            }
            let left = left.normalize();
            let forward = left.cross(up).normalize();
            Quat::from_mat3(&Mat3::from_cols(-left, up, -forward))
        }
        _ => Quat::IDENTITY,
    }
}

pub struct TerrainConform {
    carrier: NodeHandle,
    mode: u8,
    up: Option<Vec3>,
}
impl TerrainConform {
    pub(crate) fn for_pose(
        scene: &mut Scene,
        root: NodeHandle,
        model: &menilla_assets::DecodedModel,
        pose: &super::actor_pose::ActorPoseHandle,
    ) -> Result<Option<Self>> {
        let mode = model
            .source_info
            .as_ref()
            .map_or(0, |info| info.terrain_tilt);
        if mode == 0 {
            return Ok(None);
        }
        let conform = Self::attach(scene, root, mode)?;
        pose.set_conform_carrier(Some(conform.carrier));
        Ok(Some(conform))
    }

    /// A seated rider inherits the mount's slope through attachment 0.
    pub(crate) fn level_for_seat(&mut self, scene: &mut Scene) {
        self.up = None;
        scene.edit_node(self.carrier).set_rotation(Quat::IDENTITY);
    }

    pub fn carrier(&self) -> NodeHandle {
        self.carrier
    }
    pub fn detach(self, scene: &mut Scene, root: NodeHandle) {
        let Some(carrier) = scene.node(self.carrier) else {
            return;
        };
        let parent = carrier.parent().unwrap_or(root);
        let children = carrier.children().to_vec();
        for bone in children {
            scene.attach(bone, parent);
        }
        scene.remove_node(self.carrier);
    }
    /// Root bones alone move under the carrier; root yaw, collider and Core
    /// state retain their host. Source actors have a structural model root.
    pub fn attach(scene: &mut Scene, root: NodeHandle, mode: u8) -> Result<Self> {
        let rig = scene
            .animation_mixers
            .get(root)
            .context("conform actor rig missing")?
            .rig();
        // The imported mixer's binding also lists named mesh and structural
        // nodes, including the virtual prefab root. Only real M2 joints tilt.
        let bones: Vec<_> = rig
            .bones
            .iter()
            .copied()
            .filter(|&node| {
                scene
                    .name(node)
                    .and_then(|name| name.strip_prefix("m2_bone_"))
                    .is_some_and(|index| index.parse::<usize>().is_ok())
            })
            .collect();
        let top: Vec<_> = bones
            .iter()
            .copied()
            .filter(|&bone| {
                scene
                    .node(bone)
                    .and_then(|node| node.parent())
                    .is_none_or(|parent| !bones.contains(&parent))
            })
            .collect();
        let parent = top
            .first()
            .and_then(|&bone| scene.node(bone)?.parent())
            .context("conform actor has no attached root bones")?;
        ensure!(
            top.iter()
                .all(|&bone| scene.node(bone).and_then(|node| node.parent()) == Some(parent)),
            "conform root bones have different structural parents"
        );
        let carrier = scene.add_node(Node::new());
        scene.set_name(carrier, "source_terrain_conform");
        scene.attach(carrier, parent);
        for bone in top {
            scene.attach(bone, carrier);
        }
        Ok(Self {
            carrier,
            mode,
            up: None,
        })
    }
    /// One normal/step per source unit. The host samples feet+Y*2, range 6
    /// through the shared body/decal ground query before transform propagation.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        root: NodeHandle,
        normal: Option<Vec3>,
        dt: f32,
        parked: bool,
    ) -> Result<()> {
        if parked {
            self.up = None;
            return Ok(());
        }
        let world = super::source_visibility::live_world(scene, root)
            .context("conform unit transform missing")?;
        let target = tilt_target(normal);
        let up = self.up.get_or_insert_with(|| target.unwrap_or(Vec3::Y));
        if let Some(target) = target {
            *up = target + (*up - target) * DECAY.powf(dt);
        }
        let (_, yaw, _) = world.to_scale_rotation_translation();
        scene
            .edit_node(self.carrier)
            .set_rotation(conform_rotation(self.mode, yaw.inverse() * *up));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_bands_and_mode_dispatch_preserve_pitch_roll_and_freeze() {
        assert_eq!(tilt_target(None), Some(Vec3::Y));
        assert_eq!(tilt_target(Some(Vec3::new(1., 0.01, 0.))), Some(Vec3::Y));
        assert_eq!(tilt_target(Some(Vec3::new(0.9, 0.2, 0.))), None);
        let slope = Vec3::new(0., 0.9, 0.3).normalize();
        assert_eq!(tilt_target(Some(slope)), Some(slope));
        assert!((conform_rotation(1, slope) * Vec3::NEG_Z).y > 0.05);
        let side = Vec3::new(0.3, 0.9, 0.).normalize();
        assert!(conform_rotation(1, side).angle_between(Quat::IDENTITY) < 1e-3);
        assert!((conform_rotation(3, side) * Vec3::Y - side).length() < 1e-4);
        assert!(conform_rotation(2, slope).angle_between(Quat::IDENTITY) < 1e-3);
    }
}
