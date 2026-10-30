//! `worldview.rs::fly` on Myth input: the upstream axes, sensitivity, speed and order.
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

    fn write(&mut self, scene: &mut Scene) {
        let _ = scene.edit_node_transform(self.node, |transform| {
            transform.position = self.position;
            transform.rotation = Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.);
        });
    }
}
