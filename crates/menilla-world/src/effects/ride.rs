//! Source CM2Model ride-frame storage, independent of entity/scene adapters.
//! A yaw-only deck keeps gravity vertical; only boarding/leaving re-expresses a pool.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct StoredFrame(Option<(NodeHandle, Mat4)>);
impl StoredFrame {
    pub fn retarget(&mut self, now: Option<(NodeHandle, Mat4)>) -> Option<Mat4> {
        let fold = match (self.0, now) {
            (None, Some((_, a))) => Some(a.inverse()),
            (Some((_, old)), None) => Some(old),
            (Some((e0, old)), Some((e1, a))) if e0 != e1 => Some(a.inverse() * old),
            _ => None,
        };
        self.0 = now;
        fold
    }
    pub fn matrix(self) -> Mat4 {
        self.0.map_or(Mat4::IDENTITY, |(_, a)| a)
    }
    pub fn to_world(self, p: Vec3) -> Vec3 {
        self.matrix().transform_point3(p)
    }
    pub fn to_stored(self, p: Vec3) -> Vec3 {
        self.matrix().inverse().transform_point3(p)
    }
}

pub(super) fn yaw_frame(world: Mat4) -> Mat4 {
    let (_, rotation, position) = world.to_scale_rotation_translation();
    let yaw = rotation.to_euler(EulerRot::YXZ).0;
    Mat4::from_rotation_translation(Quat::from_rotation_y(yaw), position)
}

pub(super) fn retarget_pool(pool: &mut Pool, now: Option<(NodeHandle, Mat4)>) {
    if let Some(fold) = pool.ride.retarget(now) {
        let rotation = fold.to_scale_rotation_translation().1;
        for p in &mut pool.particles {
            p.position = fold.transform_point3(p.position);
            p.velocity = fold.transform_vector3(p.velocity);
            p.rotation = rotation * p.rotation;
        }
        if let Some(previous) = &mut pool.previous {
            *previous = fold.transform_point3(*previous);
        }
        pool.inherit_velocity = fold.transform_vector3(pool.inherit_velocity);
        retarget_children(&mut pool.shared, fold);
    }

}

pub(super) fn retarget_trail(trail: &mut Trail, now: Option<(NodeHandle, Mat4)>) {
    if let Some(fold) = trail.ride.retarget(now) {
        for edge in &mut trail.edges {
            edge.top = fold.transform_point3(edge.top);
            edge.bottom = fold.transform_point3(edge.bottom);
        }
        if let Some((top, bottom)) = &mut trail.head {
            *top = fold.transform_point3(*top);
            *bottom = fold.transform_point3(*bottom);
        }
    }
}

fn retarget_children(parent: &mut super::kernel::Pool, fold: Mat4) {
    let rotation = fold.to_scale_rotation_translation().1;
    for child in &mut parent.children {
        for particle in &mut child.pool.particles {
            particle.position = fold.transform_point3(particle.position);
            particle.velocity = fold.transform_vector3(particle.velocity);
            particle.rotation = rotation * particle.rotation;
        }
        if let Some(previous) = &mut child.pool.previous { *previous = fold.transform_point3(*previous); }
        child.pool.inherit_velocity = fold.transform_vector3(child.pool.inherit_velocity);
        retarget_children(&mut child.pool, fold);
    }
}
