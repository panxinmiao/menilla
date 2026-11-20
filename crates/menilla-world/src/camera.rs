//! `worldview.rs::fly` on Myth input: the upstream axes, sensitivity, speed and order.
use anyhow::{Context, Result};
use myth::prelude::*;

#[derive(Clone, Copy, Debug, Default)]
pub struct FlyInput {
    pub look_delta: Vec2,
    pub looking: bool,
    pub forward: f32,
    pub right: f32,
    pub vertical: f32,
    pub boost: bool,
    pub wheel: f32,
}

pub(super) struct ViewCamera {
    pub node: NodeHandle,
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub speed: f32,
    initial_position: Vec3,
}

impl ViewCamera {
    pub fn new(scene: &mut Scene, aspect: f32) -> Self {
        let node = scene.add_camera(Camera::new_perspective(70.0, aspect, 0.5));
        scene.active_camera = Some(node);
        let mut camera = Self {
            node,
            position: Vec3::new(0., 25., 40.),
            yaw: 0.,
            pitch: -0.5,
            speed: 100.,
            initial_position: Vec3::new(0., 25., 40.),
        };
        camera.write(scene);
        camera
    }

    pub fn set_initial(&mut self, position: Vec3, scene: &mut Scene) {
        self.initial_position = position;
        self.reset(scene);
    }

    pub fn reset(&mut self, scene: &mut Scene) {
        self.position = self.initial_position;
        self.yaw = 0.;
        self.pitch = -0.5;
        self.speed = 100.;
        self.write(scene);
    }

    pub fn step(&mut self, scene: &mut Scene, input: FlyInput, dt: f32) {
        if input.looking {
            self.yaw -= input.look_delta.x * 0.003;
            self.pitch = (self.pitch - input.look_delta.y * 0.003).clamp(-1.54, 1.54);
        }
        self.speed = (self.speed * (1. + input.wheel * 0.1)).clamp(1., 2000.);
        let rotation = Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.);
        let direction =
            rotation * Vec3::new(input.right, 0., -input.forward) + Vec3::Y * input.vertical;
        if direction.length_squared() > 0. {
            let boost = if input.boost { 5. } else { 1. };
            self.position += direction.normalize() * self.speed * boost * dt.max(0.);
        }
        self.write(scene);
    }

    pub fn set_follow_lens(
        &self,
        scene: &mut Scene,
        aspect: f32,
        near: f32,
        mark_cut: bool,
    ) -> Result<()> {
        self.set_follow_lens_with_zoom(scene, aspect, near, mark_cut, 1.)
    }

    pub fn set_follow_lens_with_zoom(
        &self,
        scene: &mut Scene,
        aspect: f32,
        near: f32,
        mark_cut: bool,
        fov_scale: f32,
    ) -> Result<()> {
        let camera = scene
            .camera_mut(self.node)
            .context("client camera removed")?;
        // The source follow camera has a 90-degree diagonal FOV. Keep its
        // identity and history across ordinary motion; a lens edit marks a cut.
        let fovy = (std::f32::consts::FRAC_PI_2 * fov_scale) / (aspect * aspect + 1.).sqrt();
        let fov = fovy.to_degrees().to_radians();
        if camera.projection_type() != ProjectionType::Perspective {
            camera.set_projection_type(ProjectionType::Perspective);
        }
        if camera.fov() != fov {
            camera.set_fov(fov);
        }
        if camera.aspect() != aspect {
            camera.set_aspect(aspect);
        }
        if camera.near() != near {
            camera.set_near(near);
        }
        if camera.far() != 3000. {
            camera.set_far(3000.);
        }
        if mark_cut {
            camera.mark_camera_cut();
        }
        Ok(())
    }

    fn write(&mut self, scene: &mut Scene) {
        let _ = scene.edit_node_transform(self.node, |transform| {
            transform.position = self.position;
            transform.rotation = Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myth::scene::{CameraSample, CameraViewSettings, CameraViewState};

    #[test]
    fn follow_lens_keeps_movement_history_and_cuts_on_real_lens_or_scene_changes() {
        fn sample(scene: &mut Scene, owner: &ViewCamera) -> CameraSample {
            let frame = scene.publish_frame();
            let scene = frame.scene();
            scene
                .camera(owner.node)
                .unwrap()
                .sample_for_world(&scene.world_transform(owner.node).unwrap())
                .unwrap()
        }

        let mut scene = Scene::new();
        let camera = ViewCamera::new(&mut scene, 4. / 3.);
        let mut view = CameraViewState::default();
        let initial_output = CameraViewSettings::new(800, 600);
        camera
            .set_follow_lens(&mut scene, 4. / 3., 0.1, false)
            .unwrap();
        let first = sample(&mut scene, &camera);
        let aspect = 4.0_f32 / 3.0;
        let fovy = std::f32::consts::FRAC_PI_2 / (aspect * aspect + 1.).sqrt();
        let mut expected = Camera::new_perspective(fovy.to_degrees(), aspect, 0.1);
        expected.set_far(3000.);
        assert_eq!(first.fov.to_bits(), expected.fov().to_bits());
        assert_eq!(first.aspect.to_bits(), expected.aspect().to_bits());
        assert_eq!(first.near.to_bits(), expected.near().to_bits());
        assert_eq!(first.far.to_bits(), expected.far().to_bits());
        assert_eq!(view.prepare(&first, initial_output).unwrap().camera_cut, 1);
        assert!(view.commit());

        scene.edit_node(camera.node).set_position(0.1, 25., 40.);
        camera
            .set_follow_lens(&mut scene, aspect, 0.1, false)
            .unwrap();
        let moving = sample(&mut scene, &camera);
        assert_ne!(moving.view_matrix(), first.view_matrix());
        assert_eq!(moving.source_id, first.source_id);
        assert_eq!(moving.cut_epoch, first.cut_epoch);
        assert_eq!(view.prepare(&moving, initial_output).unwrap().camera_cut, 0);
        assert!(view.commit());

        let resized_output = CameraViewSettings::new(1200, 600);
        camera.set_follow_lens(&mut scene, 2., 0.1, false).unwrap();
        let resized = sample(&mut scene, &camera);
        assert_eq!(resized.aspect, 2.);
        assert_eq!(resized.source_id, moving.source_id);
        assert!(resized.cut_epoch > moving.cut_epoch);
        assert_eq!(
            view.prepare(&resized, resized_output).unwrap().camera_cut,
            1
        );
        assert!(view.commit());

        camera.set_follow_lens(&mut scene, 2., 0.2, false).unwrap();
        let near = sample(&mut scene, &camera);
        assert_eq!(near.near, 0.2);
        assert_eq!(near.source_id, resized.source_id);
        assert!(near.cut_epoch > resized.cut_epoch);
        assert_eq!(view.prepare(&near, resized_output).unwrap().camera_cut, 1);
        assert!(view.commit());
        // An authoritative reseat invalidates history even when it leaves this
        // scene, lens and pose unchanged.
        camera.set_follow_lens(&mut scene, 2., 0.2, true).unwrap();
        let reseated = sample(&mut scene, &camera);
        assert_eq!(reseated.source_id, near.source_id);
        assert_eq!(reseated.view_matrix(), near.view_matrix());
        assert_eq!(reseated.cut_epoch, near.cut_epoch + 1);
        assert_eq!(
            view.prepare(&reseated, resized_output).unwrap().camera_cut,
            1
        );
        assert!(view.commit());
        camera.set_follow_lens(&mut scene, 2., 0.2, false).unwrap();
        let unchanged = sample(&mut scene, &camera);
        assert_eq!(unchanged.cut_epoch, reseated.cut_epoch);
        assert_eq!(
            view.prepare(&unchanged, resized_output).unwrap().camera_cut,
            0
        );
        assert!(view.commit());

        camera
            .set_follow_lens_with_zoom(&mut scene, 2., 0.2, false, 1. / 6.)
            .unwrap();
        let scoped = sample(&mut scene, &camera);
        assert!((scoped.fov - unchanged.fov / 6.).abs() < 1e-6);
        assert_eq!(scoped.source_id, unchanged.source_id);
        assert!(scoped.cut_epoch > unchanged.cut_epoch);
        assert_eq!(view.prepare(&scoped, resized_output).unwrap().camera_cut, 1);
        assert!(view.commit());

        let mut other_scene = Scene::new();
        let next = ViewCamera::new(&mut other_scene, 2.);
        next.set_follow_lens(&mut other_scene, 2., 0.2, false)
            .unwrap();
        let switched = sample(&mut other_scene, &next);
        assert_ne!(switched.source_id, unchanged.source_id);
        assert_eq!(
            view.prepare(&switched, resized_output).unwrap().camera_cut,
            1
        );
    }
}
