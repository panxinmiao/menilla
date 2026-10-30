//! Source simulation adapters; model-local vectors remain raw WoW Z-up.
use super::*;
#[derive(Default)]
pub(super) struct Pool {
    pub(super) ride: ride::StoredFrame,
    pub(super) shared: super::kernel::Pool,
}
impl std::ops::Deref for Pool {
    type Target = super::kernel::Pool;
    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}
impl std::ops::DerefMut for Pool {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shared
    }
}
#[derive(Default)]
pub(super) struct Trail {
    pub(super) ride: ride::StoredFrame,
    pub(super) shared: super::kernel::Trail,
}
impl std::ops::Deref for Trail {
    type Target = super::kernel::Trail;
    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}
impl std::ops::DerefMut for Trail {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shared
    }
}

#[allow(clippy::too_many_arguments)] // Authored tracks, live bone frame and clocks are explicit simulation inputs.
pub(super) fn simulate_pool(
    def: &ParticleEmitterDef,
    pool: &mut Pool,
    transform: Mat4,
    seq: Option<usize>,
    time: f32,
    age: f32,
    dt: f32,
    enabled: bool,
    rng: &mut u32,
    budget: &mut usize,
    ground: &dyn Fn(Vec3) -> Option<f32>,
    density_lod: f32,
) -> (usize, usize) {
    let storage = pool.ride.matrix();
    super::kernel::simulate_pool(
        def,
        &mut pool.shared,
        transform,
        seq,
        time,
        age,
        dt,
        enabled,
        rng,
        budget,
        ground,
        density_lod,
        storage,
    )
}

pub(super) fn particle_batch(
    emitter: &Emitter,
    pool: &Pool,
    transform: Mat4,
    right: Vec3,
    up: Vec3,
    eye: Vec3,
    size_scale: f32,
) -> FxBatch {
    let def = &emitter.source;
    particle_quads(
        def,
        emitter.texture,
        pool,
        transform,
        right,
        up,
        def.model_space(),
        pool.ride.matrix(),
        eye,
        size_scale,
    )
}

pub(super) fn particle_quads(
    def: &ParticleEmitterDef,
    texture: usize,
    pool: &Pool,
    transform: Mat4,
    right: Vec3,
    up: Vec3,
    model_space: bool,
    stored_to_world: Mat4,
    eye: Vec3,
    size_scale: f32,
) -> FxBatch {
    super::kernel::particle_quads_in_space(
        def,
        texture,
        &pool.shared.particles,
        transform,
        right,
        up,
        model_space,
        stored_to_world,
        eye,
        size_scale,
    )
}

pub(super) fn simulate_trail(
    def: &RibbonEmitterDef,
    trail: &mut Trail,
    transform: Mat4,
    anim: u16,
    time: f32,
    dt: f32,
    emitting: bool,
) -> usize {
    super::kernel::simulate_trail(def, &mut trail.shared, transform, anim, time, dt, emitting)
}
pub(super) fn ribbon_batch(r: &Ribbon, trail: &Trail) -> FxBatch {
    super::kernel::ribbon_batch_in_space(r, &trail.shared, trail.ride.matrix())
}
