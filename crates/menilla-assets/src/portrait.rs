//! CPU portrait framing facts from pinned 63167449 entities/display + portrait/framing.
use anyhow::Result;
use glam::{Affine3A, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Camera {
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub roll: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Anchors {
    pub camera: Option<Camera>,
    /// Model-local Myth axes, pre-scale, at bind pose.
    pub head: Option<Vec3>,
    pub pivot_height: f32,
    pub ground_radius: f32,
}
impl Anchors {
    /// Read alongside the body's existing source bytes, never from a frame render.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let skeleton = benilla_formats::parse_m2_skeleton(bytes)?;
        let head = skeleton
            .bones
            .iter()
            .find(|b| b.key_bone == 6)
            .map(|b| crate::wow_to_myth(b.pivot))
            .or_else(|| {
                benilla_formats::parse_m2_attachments(bytes)
                    .ok()?
                    .iter()
                    .find(|a| a.id == 11)
                    .map(|a| crate::wow_to_myth(a.position))
            });
        let bounds = benilla_formats::parse_m2_bounds(bytes)?;
        Ok(Self {
            camera: benilla_formats::parse_m2_portrait_camera(bytes).map(|c| Camera {
                position: c.position,
                target: c.target,
                fov: c.fov,
                near: c.near_clip,
                far: c.far_clip,
                roll: c.roll,
            }),
            head,
            pivot_height: bounds.pivot_z.map_or_else(
                || 0.9 * (bounds.bbox_max[2] - bounds.bbox_min[2]).max(0.),
                |z| z + 0.0972,
            ),
            ground_radius: bounds.ring_footprint,
        })
    }
    /// Source frame(): authored diagonal FOV through square aspect, else the
    /// exact three-quarter head fallback. Returns vertical FOV, near and eye.
    pub fn frame(&self) -> (f32, f32, Affine3A) {
        if let Some(c) = self.camera {
            let eye = crate::wow_to_myth(c.position);
            let target = crate::wow_to_myth(c.target);
            let up = Quat::from_axis_angle((target - eye).normalize_or_zero(), c.roll) * Vec3::Y;
            return (
                c.fov / std::f32::consts::SQRT_2,
                c.near,
                Affine3A::from_mat4(Mat4::look_at_rh(eye, target, up).inverse()),
            );
        }
        let neck = if self.pivot_height > 0.01 {
            self.pivot_height
        } else {
            1.8
        };
        let target = self.head.unwrap_or(Vec3::new(0., 1.05 * neck, 0.));
        let window = (0.34 * neck).max(0.9 * self.ground_radius).clamp(0.55, 1.1);
        let distance = (window * 0.5) / (0.5f32 * 0.5).tan();
        let offset = Quat::from_rotation_y(0.42) * Vec3::new(0., 0., -distance);
        (
            0.5,
            0.02,
            Affine3A::from_mat4(Mat4::look_at_rh(target + offset, target, Vec3::Y).inverse()),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authored_portrait_keeps_first_camera_values_and_square_diagonal_lens() {
        let a = Anchors {
            camera: Some(Camera {
                position: [3., 0., 2.],
                target: [0., 0., 2.],
                fov: 0.8,
                near: 0.025,
                far: 99.,
                roll: 0.,
            }),
            head: None,
            pivot_height: 9.,
            ground_radius: 8.,
        };
        let (fov, near, world) = a.frame();
        assert_eq!(fov, 0.8 / std::f32::consts::SQRT_2);
        assert_eq!(near, 0.025);
        assert!(
            (glam::Vec3::from(world.translation) - crate::wow_to_myth([3., 0., 2.])).length()
                < 1e-6
        );
    }
    #[test]
    fn camera_less_head_frame_uses_source_window_and_yaw_without_body_fit() {
        let a = Anchors {
            camera: None,
            head: Some(Vec3::new(0., 2., 0.)),
            pivot_height: 2.,
            ground_radius: 0.1,
        };
        let (fov, near, world) = a.frame();
        assert_eq!((fov, near), (0.5, 0.02));
        let expected = Vec3::new(0., 2., 0.)
            + Quat::from_rotation_y(0.42) * Vec3::new(0., 0., -(0.68 * 0.5) / (0.25f32).tan());
        assert!((glam::Vec3::from(world.translation) - expected).length() < 1e-6);
    }
}
