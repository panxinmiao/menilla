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
    pub fn carrier(&self) -> NodeHandle {
        self.carrier
    }
    pub fn detach(self, scene: &mut Scene, root: NodeHandle) {
        let children = scene
            .node(self.carrier)
            .map_or_else(Vec::new, |node| node.children().to_vec());
        for bone in children {
            scene.attach(bone, root);
        }
        scene.remove_node(self.carrier);
    }
    /// Root bones alone move under the carrier; root yaw, collider and Core
    /// state retain their host. Source actors have a structural model root.
    pub fn attach(scene: &mut Scene, root: NodeHandle, mode: u8) -> Result<Self> {
        let bones = scene
            .animation_mixers
            .get(root)
            .context("conform actor rig missing")?
            .rig()
            .bones
            .clone();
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
        ensure!(!top.is_empty(), "conform actor has no root bones");
        ensure!(
            top.iter()
                .all(|&bone| scene.node(bone).and_then(|node| node.parent()) == Some(root)),
            "conform root bone has a non-unit structural parent"
        );
        let carrier = scene.add_node(Node::new());
        scene.set_name(carrier, "source_terrain_conform");
        scene.attach(carrier, root);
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
