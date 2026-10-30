//! Model-owned admission/storage seam into the shared recursive source kernel.
pub(super) use super::kernel::recursive::{accepted_sources, live_count, prepare, Definition};
use super::*;
pub(super) fn simulate(
    emitter: &Emitter,
    parent: &mut Pool,
    placement: Mat4,
    age: f32,
    dt: f32,
    emitting: bool,
    budget: &mut usize,
    density_lod: f32,
) -> (usize, usize) {
    super::kernel::recursive::simulate(
        emitter,
        &mut parent.shared,
        placement,
        age,
        dt,
        emitting,
        budget,
        density_lod,
    )
}
pub(super) fn append(
    emitter: &Emitter,
    parent: &Pool,
    placement: Mat4,
    right: Vec3,
    up: Vec3,
    eye: Vec3,
    size_scale: f32,
    lit_scene: bool,
    committed: Option<[f32; 3]>,
    frame: &mut FxFrame,
) {
    super::kernel::recursive::append(
        emitter,
        &parent.shared,
        placement,
        right,
        up,
        eye,
        size_scale,
        parent.ride.matrix(),
        lit_scene,
        committed,
        frame,
    )
}
