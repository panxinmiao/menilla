//! Model-owned stored-frame seam into the shared source geometry-particle kernel.
pub(super) use super::kernel::geometry::Geometry;
use super::*;
pub(super) fn append(
    geometry: &Geometry,
    def: &ParticleEmitterDef,
    pool: &Pool,
    transform: Mat4,
    eye: Vec3,
    light: Option<&lighting::SourceEffectFrame>,
    frame: &mut FxFrame,
) {
    super::kernel::geometry::append_in_space(
        geometry,
        def,
        &pool.shared.particles,
        pool.ride.matrix(),
        transform,
        eye,
        light,
        frame,
    )
}
