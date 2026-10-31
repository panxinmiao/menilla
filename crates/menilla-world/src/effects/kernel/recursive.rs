//! Pinned benilla particles::wire_child_emitters and particles/sim::drive_child.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! A child pool follows the parent particles, never an ambient emitter. Children
//! inherit the parent's storage space, anchor and alpha, but own their tracks,
//! RNG, texture, blend, fog and committed-light verdict.
use super::*;

pub fn accepted_sources(
    sources: impl IntoIterator<Item = ParticleEmitterDef>,
) -> impl Iterator<Item = ParticleEmitterDef> {
    sources.into_iter().take(4).filter(|child| {
        child.texture.is_some()
            && child.params.peak_lifespan() > 0.
            && child.timing.peak_rate() > 0.
    })
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Definition {
    pub source: ParticleEmitterDef,
    pub texture: usize,
}
pub struct Live {
    pub pool: Pool,
    pub rng: u32,
}
pub fn live_count(pool: &Pool) -> usize {
    pool.particles.len()
        + pool
            .children
            .iter()
            .map(|child| child.pool.particles.len())
            .sum::<usize>()
}
pub fn prepare(pool: &mut Pool, emitter: &Emitter, seed: u32) {
    if pool.children.len() == emitter.children.len() {
        return;
    }
    let mut seed = seed.rotate_left(7) | 1;
    pool.children = emitter
        .children
        .iter()
        .map(|_| {
            seed = seed.wrapping_mul(0x9E37_79B9) | 1;
            Live {
                pool: Pool::default(),
                rng: seed,
            }
        })
        .collect();
}

// Verbatim arithmetic from the pinned source (the source's scale is 1 in our
// current effect-density configuration). A stopped gate discards fractional debt.
fn accumulate(
    is_burst: bool,
    rate: f32,
    emitting: bool,
    dt: f32,
    accumulator: &mut f32,
    gate_prev: &mut bool,
    density_lod: f32,
) {
    accumulate_emission(is_burst, rate, emitting, density_lod, dt, accumulator, gate_prev);
}

pub fn simulate(
    emitter: &Emitter,
    parent: &mut Pool,
    placement: Mat4,
    age: f32,
    dt: f32,
    emitting: bool,
    budget: &mut usize,
    density_lod: f32,
) -> (usize, usize) {
    if dt <= 0. {
        return (0, 0);
    }
    let anchored = !emitter.source.model_space();
    let mut births = 0;
    for (definition, live) in emitter.children.iter().zip(&mut parent.children) {
        let def = &definition.source;
        let on = emitting && def.timing.emitting(None, age, f64::from(age));
        let rate = def.timing.rate(None, age, f64::from(age));
        let now = def.params.sample(None, age, f64::from(age));
        let origin = Vec3::from_array(def.position);
        for p in &parent.particles {
            accumulate(
                def.burst(),
                rate,
                on,
                dt,
                &mut live.pool.fraction,
                &mut live.pool.gate,
                density_lod,
            );
            while live.pool.fraction >= 1. && live.pool.particles.len() < MAX_POOL && *budget > 0 {
                live.pool.fraction -= 1.;
                let (base, dir) = emit::emit_local(def, &now, &mut live.rng);
                let speed =
                    now.emission_speed * (1. + now.speed_variation * emit::rand_s11(&mut live.rng));
                // The parent placement already contains the WoW-to-Myth basis;
                // vectors fold without translation, around each parent particle.
                let fold = |v| {
                    if anchored {
                        placement.transform_vector3(v)
                    } else {
                        v
                    }
                };
                let mut velocity = fold(dir * speed);
                if def.inherits_emitter_motion() {
                    velocity +=
                        (1. + now.speed_variation * emit::rand_s11(&mut live.rng)) * p.velocity;
                }
                let phase = emit::next_u32(&mut live.rng);
                live.pool.particles.push(Particle {
                    position: p.position + fold(base - origin),
                    velocity,
                    age: if def.burst() {
                        0.
                    } else {
                        emit::rand01(&mut live.rng) * dt.min(0.1)
                    },
                    life: now.lifespan,
                    phase,
                    fresh: true,
                    rotation: Quat::IDENTITY,
                    angular_velocity: Vec3::ZERO,
                });
                *budget -= 1;
                births += 1;
            }
        }
        // Children integrate AFTER same-frame births (parent pools integrate
        // before births). No child ground snap, outbound kill or follow-delta.
        let step = ParticleStep {
            dt,
            gravity: if anchored { Vec3::NEG_Y } else { Vec3::NEG_Z } * now.gravity,
            drag: def.drag,
            follow: Vec3::ZERO,
            kill_origin: None,
        };
        live.pool
            .particles
            .retain_mut(|p| integrate_particle(p, &step));
    }
    // Saturation keeps its fractional debt, matching the source's while guard.
    (births, 0)
}

pub fn append(
    emitter: &Emitter,
    parent: &Pool,
    placement: Mat4,
    right: Vec3,
    up: Vec3,
    eye: Vec3,
    size_scale: f32,
    storage: Mat4,
    lit_scene: bool,
    committed: Option<[f32; 3]>,
    frame: &mut FxFrame,
) {
    for (definition, live) in emitter.children.iter().zip(&parent.children) {
        let mut batch = particle_quads_in_space(
            &definition.source,
            definition.texture,
            &live.pool.particles,
            placement,
            right,
            up,
            emitter.source.model_space(),
            storage,
            eye,
            size_scale,
        );
        if lit_scene {
            lighting::quad_light(&mut batch, definition.source.lit, committed);
            lighting::particle_fog(&mut batch, definition.source.flags, definition.source.blend);
        }
        if !batch.vertices.is_empty() {
            frame.batches.push(batch);
        }
    }
}

#[cfg(test)]
#[path = "recursive_tests.rs"]
mod tests;
