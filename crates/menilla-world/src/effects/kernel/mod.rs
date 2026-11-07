//! Shared source FX data, clocks, particle/trail integration and draw construction.
//! Hosts supply transforms, clocks, source phase and ground queries; no gameplay identities.
pub mod chain;
pub mod geometry;
pub mod ground;
pub mod model_events;
pub mod prepare;
pub mod recursive;
pub mod routing;
use super::{emit, lighting, pose, FxBatch, FxBlend, FxFrame, FxVertex};
use benilla_formats::{
    self as bf, GlobalSeqBone, ModelAnimation, ParticleEmitterDef, RenderSubmesh, RibbonEmitterDef,
    Skeleton,
};
use myth::prelude::{Mat4, Quat, Vec3};
#[cfg(test)]
use serde_json::Value;
pub const MAX_POOL: usize = 1024;
pub const MAX_EDGES: usize = 512;
#[derive(Clone, Copy)]
pub struct ObjectClock {
    pub slot: Option<usize>,
    pub frozen: bool,
}
/// The source animation clock consumes these already-resolved owner facts.
pub struct InstanceSource {
    pub object_clock: Option<ObjectClock>,
    pub age: f32,
    pub duration: f32,
    pub decay_age: Option<f32>,
    pub stage: Stage,
    pub hold_birth: bool,
}
pub use menilla_assets::spell_visual::SpellVisualStage as Stage;
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Mesh {
    pub source: RenderSubmesh,
    pub texture: usize,
    pub stage1_texture: Option<usize>,
    pub ground_corners: Option<[usize; 4]>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Emitter {
    pub source: ParticleEmitterDef,
    pub texture: usize,
    pub geometry: Option<geometry::Geometry>,
    pub children: Vec<recursive::Definition>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Ribbon {
    pub source: RibbonEmitterDef,
    pub texture: usize,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Model {
    pub path: String,
    /// Authored M2 bounds retained by host-decoded independent effect owners.
    pub bounds: Option<bf::M2Bounds>,
    pub owner_reach: f32,
    pub meshes: Vec<Mesh>,
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    pub animations: Vec<ModelAnimation>,
    pub idle_seq: Option<usize>,
    pub emitters: Vec<Emitter>,
    pub ribbons: Vec<Ribbon>,
}
impl Model {
    pub fn clip(&self, id: u16) -> Option<&ModelAnimation> {
        self.animations.iter().find(|a| a.anim_id == id)
    }
    /// Source M2 loader first_seq_span is the flash deadline; Stand's own
    /// span independently owns the animation lifecycle's Hold handover.
    pub fn lifetime_span(&self) -> f32 {
        self.animations
            .first()
            .map(|a| a.duration)
            .filter(|d| *d > 0.)
            .unwrap_or(1.)
    }
    pub fn birth_span(&self) -> f32 {
        self.clip(0)
            .or_else(|| self.animations.first())
            .map_or(1., |a| a.duration.max(0.02))
    }
    pub fn clock(&self, i: &InstanceSource) -> (Option<&ModelAnimation>, f32) {
        let clock = self.model_clock(i);
        (clock.clip, clock.time)
    }
    /// Rendering and marker crossing read the same resolved owner clock.
    fn model_clock(&self, i: &InstanceSource) -> model_events::ModelClock<'_> {
        let clock = model_events::ModelClock::new;
        if let Some(object) = i.object_clock {
            let clip = object
                .slot
                .and_then(|slot| self.animations.iter().find(|c| c.seq_index == slot));
            return clock(
                clip,
                if object.frozen { 0. } else { i.age },
                clip.is_some_and(|c| c.looping),
                0,
            );
        }
        // CMissile owns one sequence; its real flight freezes on destruction.
        if i.stage == Stage::Missile {
            let clip = self
                .clip(144)
                .or_else(|| self.clip(0))
                .or_else(|| self.animations.first());
            return clock(
                clip,
                if i.decay_age.is_some() {
                    i.duration
                } else {
                    i.age
                },
                clip.is_some_and(|c| c.looping),
                1,
            );
        }
        if let Some(t) = i.decay_age {
            if let Some(decay) = self.clip(159) {
                return model_events::ModelClock {
                    clip: Some(decay),
                    time: t,
                    phase: t,
                    looping: false,
                    arm: 2,
                };
            }
            let birth = self.clip(0).or_else(|| self.animations.first());
            return clock(birth, i.duration, false, 2);
        }
        let birth = self.clip(0).or_else(|| self.animations.first());
        if (i.stage == Stage::State || i.hold_birth) && i.age >= self.birth_span() {
            if let Some(hold) = self.clip(158) {
                return clock(Some(hold), i.age - self.birth_span(), true, 3);
            }
        }
        clock(
            birth,
            i.age,
            birth.is_some_and(|c| {
                c.looping || matches!(i.stage, Stage::Precast | Stage::Channel | Stage::Area)
            }),
            4,
        )
    }
    pub fn has_live_decay(&self, i: &InstanceSource) -> bool {
        i.stage != Stage::Missile
            && self
                .clip(159)
                .is_some_and(|a| i.decay_age.is_some_and(|age| age < a.duration))
    }
}
pub fn sequence_time(age: f32, duration: f32, looping: bool) -> f32 {
    if looping {
        age.rem_euclid(duration.max(0.01))
    } else {
        age.min(duration)
    }
}
pub struct Particle {
    pub position: Vec3,
    pub velocity: Vec3,
    pub age: f32,
    pub life: f32,
    pub phase: u32,
    pub fresh: bool,
    pub rotation: Quat,
    pub angular_velocity: Vec3,
}
#[derive(Default)]
pub struct Pool {
    pub particles: Vec<Particle>,
    pub fraction: f32,
    pub gate: bool,
    pub previous: Option<Vec3>,
    pub inherit_age: f32,
    pub inherit_velocity: Vec3,
    pub children: Vec<recursive::Live>,
}
pub struct Edge {
    pub top: Vec3,
    pub bottom: Vec3,
    pub age: f32,
}
#[derive(Default)]
pub struct Trail {
    pub edges: Vec<Edge>,
    pub fraction: f32,
    pub visible: bool,
    pub head: Option<(Vec3, Vec3)>,
    pub age: f32,
}
pub fn particle_blend(blend: bf::ParticleBlend) -> FxBlend {
    match blend {
        bf::ParticleBlend::Add => FxBlend::Add,
        bf::ParticleBlend::Alpha => FxBlend::Alpha,
        bf::ParticleBlend::AlphaKey => FxBlend::AlphaKey,
        bf::ParticleBlend::Opaque => FxBlend::Opaque,
    }
}
pub fn batch(texture: usize, blend: FxBlend) -> FxBatch {
    FxBatch {
        owner_sort_key: None,
        texture,
        blend,
        vertices: Vec::new(),
        indices: Vec::new(),
        depth_write: matches!(blend, FxBlend::Opaque | FxBlend::AlphaKey),
        depth_test: true,
        two_sided: true,
        wrap_u: true,
        wrap_v: true,
        depth_bias: 0,
        lighting: None,
    }
}
pub fn quad(batch: &mut FxBatch, corners: [Vec3; 4], uv: [[f32; 2]; 4], color: [f32; 4]) {
    let n = batch.vertices.len() as u32;
    batch
        .vertices
        .extend(corners.into_iter().zip(uv).map(|(p, uv)| FxVertex {
            position: p.to_array(),
            uv,
            color,
        }));
    batch.indices.extend([n, n + 1, n + 2, n, n + 2, n + 3]);
}

#[allow(clippy::too_many_arguments)] // Authored tracks, live bone frame and clocks are explicit simulation inputs.
pub fn simulate_pool(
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
    storage: Mat4,
) -> (usize, usize) {
    let now = def.params.sample(seq, time, age as f64);
    let anchored = !def.model_space();
    let origin = transform.transform_point3(Vec3::from(def.position));
    let delta = pool.previous.map_or(Vec3::ZERO, |p| origin - p);
    pool.previous = Some(origin);
    let follow = if def.follow_emitter() {
        def.follow_line().map_or(0., |(slope, base)| {
            (slope * delta.length() / dt + base).clamp(0., 1.)
        })
    } else {
        0.
    };
    pool.inherit_age += dt;
    if def.inherits_emitter_motion() && pool.inherit_age > 1. / 30. {
        pool.inherit_velocity = if pool.particles.is_empty() {
            Vec3::ZERO
        } else {
            delta * ((1. / 30.) / pool.inherit_age) * def.inherit_scale
        };
        pool.inherit_age = 0.;
    }
    let local_delta = if anchored {
        delta
    } else {
        transform.inverse().transform_vector3(delta)
    };
    let step = ParticleStep {
        dt,
        gravity: if anchored { Vec3::NEG_Y } else { Vec3::NEG_Z } * now.gravity,
        drag: def.drag,
        follow: local_delta * follow,
        kill_origin: def.kill_outbound().then_some(if anchored {
            origin
        } else {
            Vec3::from(def.position)
        }),
    };
    pool.particles.retain_mut(|p| integrate_particle(p, &step));
    accumulate_emission(
        def.burst(),
        def.timing.rate(seq, time, age as f64),
        enabled && def.timing.emitting(seq, time, age as f64),
        density_lod,
        dt,
        &mut pool.fraction,
        &mut pool.gate,
    );
    let wanted = pool.fraction.floor().max(0.) as usize;
    let count = wanted
        .min(MAX_POOL.saturating_sub(pool.particles.len()))
        .min(*budget);
    *budget -= count;
    pool.fraction -= count as f32;
    for _ in 0..count {
        let (local, dir) = emit::emit_local(def, &now, rng);
        let speed = now.emission_speed * (1. + now.speed_variation * emit::rand_s11(rng));
        let mut position = if anchored {
            transform.transform_point3(local)
        } else {
            local
        };
        let velocity = dir * speed;
        let mut velocity = if anchored {
            transform.transform_vector3(velocity)
        } else {
            velocity
        };
        if def.inherits_emitter_motion() && pool.inherit_velocity != Vec3::ZERO {
            velocity += if anchored {
                pool.inherit_velocity
            } else {
                transform.inverse().transform_vector3(pool.inherit_velocity)
            } * (1. + emit::rand_s11(rng) * now.speed_variation);
        }
        if def.ground_snap() && anchored {
            let world = storage.transform_point3(position);
            if let Some(height) = ground(world).filter(|h| (0. ..=20.).contains(&(world.y - h))) {
                position = storage
                    .inverse()
                    .transform_point3(world.with_y(height + def.over_life.sample(0.).size));
            }
        }
        let (rotation, angular_velocity) = if def.geometry_model.is_some() {
            geometry::birth(
                anchored,
                Vec3::from(def.angular_velocity_min),
                Vec3::from(def.angular_velocity_max),
                def.tumble_random_sign(),
                transform,
                rng,
            )
        } else {
            (Quat::IDENTITY, Vec3::ZERO)
        };
        let phase = emit::next_u32(rng);
        let birth_age = if def.burst() {
            0.
        } else {
            emit::rand01(rng) * dt.min(0.1)
        };
        pool.particles.push(Particle {
            position,
            velocity,
            age: birth_age,
            life: now.lifespan,
            phase,
            fresh: true,
            rotation,
            angular_velocity,
        });
    }
    (count, wanted - count)
}

pub struct ParticleStep {
    pub dt: f32,
    pub gravity: Vec3,
    pub drag: f32,
    pub follow: Vec3,
    pub kill_origin: Option<Vec3>,
}

// Pinned benilla particles/sim.rs: pre-gravity displacement, half acceleration,
// post-step drag, and outbound kill measured relative to the live emitter.
pub fn integrate_particle(p: &mut Particle, step: &ParticleStep) -> bool {
    p.age += step.dt;
    if p.age >= p.life {
        return false;
    }
    if !p.fresh {
        p.position += step.follow;
    }
    p.fresh = false;
    geometry::integrate(&mut p.rotation, p.angular_velocity, step.dt);
    let velocity = p.velocity;
    p.position += velocity * step.dt;
    p.position += ((step.gravity * 0.5) * step.dt) * step.dt;
    p.velocity += step.gravity * step.dt;
    p.velocity -= p.velocity * (step.dt * step.drag).min(1.);
    p.position.is_finite()
        && step
            .kill_origin
            .is_none_or(|origin| velocity.dot(p.position - origin) <= 0.)
}

pub fn particle_batch(
    emitter: &Emitter,
    pool: &Pool,
    transform: Mat4,
    right: Vec3,
    up: Vec3,
    eye: Vec3,
) -> FxBatch {
    particle_quads_in_space(
        &emitter.source,
        emitter.texture,
        &pool.particles,
        transform,
        right,
        up,
        emitter.source.model_space(),
        Mat4::IDENTITY,
        eye,
        1.0,
    )
}

pub fn particle_quads_in_space(
    def: &ParticleEmitterDef,
    texture: usize,
    particles: &[Particle],
    transform: Mat4,
    right: Vec3,
    up: Vec3,
    model_space: bool,
    stored_to_world: Mat4,
    eye: Vec3,
    size_scale: f32,
) -> FxBatch {
    let mut out = batch(texture, particle_blend(def.blend));
    let instance_frame = transform * pose::basis().inverse();
    let (instance_scale, instance_rotation, _) = instance_frame.to_scale_rotation_translation();
    let ordered: Vec<usize> = if def.sorted() {
        let forward = up.cross(right);
        let draw = if model_space {
            transform
        } else {
            stored_to_world
        };
        let origin = draw.transform_point3(Vec3::ZERO);
        let axis = |v| (draw.transform_point3(v) - origin).dot(forward);
        let [m02, m12, m22, m32] = [
            axis(Vec3::X),
            axis(Vec3::Y),
            axis(Vec3::Z),
            (origin - eye).dot(forward),
        ];
        depth_order(
            particles
                .iter()
                .map(|p| m22 * p.position.z + m12 * p.position.y + m02 * p.position.x + m32),
        )
    } else {
        (0..particles.len()).collect()
    };
    for index in ordered {
        let p = &particles[index];
        let noise = emit::twinkle_noise(def.twinkle_speed, p.age, p.phase);
        if def.twinkle_percent < 1. && noise > def.twinkle_percent {
            continue;
        }
        let life = def.over_life.sample(p.age / p.life);
        let scale = if def.scale_size_by_instance() {
            instance_scale.x.max(1e-4)
        } else {
            size_scale
        };
        let half = life.size * def.twinkle(noise) * scale;
        let center = if model_space {
            transform.transform_point3(p.position)
        } else {
            stored_to_world.transform_point3(p.position)
        };
        let (base_r, base_u) = if def.xy_quad() {
            (
                instance_rotation
                    * (pose::basis().transform_vector3(Vec3::Y) * instance_scale.x.max(1e-4)),
                instance_rotation
                    * (pose::basis().transform_vector3(Vec3::NEG_X) * instance_scale.x.max(1e-4)),
            )
        } else {
            (right, up)
        };
        if def.head_tail != 1 {
            let angle = emit::spin_angle(def.spin, p.age, p.phase);
            let (s, c) = angle.sin_cos();
            let r = (base_r * c + base_u * s) * half;
            let u = (base_u * c - base_r * s) * half;
            quad(
                &mut out,
                [
                    center - r - u,
                    center + r - u,
                    center + r + u,
                    center - r + u,
                ],
                cell_uv(def.tile_cols, def.tile_rows, life.head_cell),
                life.color,
            );
        }
        if def.head_tail >= 1 {
            let velocity = if model_space {
                transform.transform_vector3(p.velocity)
            } else {
                stored_to_world.transform_vector3(p.velocity)
            };
            let tail = -velocity
                * if def.tail_clamps_to_age() {
                    def.tail_time.min(p.age)
                } else {
                    def.tail_time
                };
            let (tr, tu) = (tail.dot(right), tail.dot(up));
            let l2 = tr * tr + tu * tu;
            let uv = cell_uv(def.tile_cols, def.tile_rows, life.tail_cell);
            if l2 < 7.7e-4 {
                let r = right * half;
                let u = up * half;
                quad(
                    &mut out,
                    [
                        center - r - u,
                        center + r - u,
                        center + r + u,
                        center - r + u,
                    ],
                    uv,
                    life.color,
                );
            } else {
                let perp = (up * tr - right * tu) * (half / l2.sqrt());
                quad(
                    &mut out,
                    [
                        center - perp,
                        center + perp,
                        center + tail + perp,
                        center + tail - perp,
                    ],
                    [uv[0], uv[3], uv[2], uv[1]],
                    life.color,
                );
            }
        }
    }
    out
}
pub fn cell_uv(cols: u16, rows: u16, cell: u16) -> [[f32; 2]; 4] {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let x = (cell % cols) as f32 / cols as f32;
    let y = (cell / cols) as f32 / rows as f32;
    let u = x + 1. / cols as f32;
    let v = y + 1. / rows as f32;
    [[x, v], [u, v], [u, y], [x, y]]
}

pub fn mesh_batch(
    mesh: &Mesh,
    palette: &[Mat4],
    transform: Mat4,
    seq: Option<usize>,
    time: f32,
    age: f32,
) -> Option<FxBatch> {
    let m = &mesh.source;
    let alpha = m
        .alpha_anim
        .as_ref()
        .map_or(1., |a| a.sample(seq, time, age as f64));
    if alpha < 1e-4 {
        return None;
    }
    let mut rgb = m
        .rgb_anim
        .as_ref()
        .map_or([1.; 3], |a| a.sample(a.clock(time, age as f64)));
    if let Some(a) = m.rgb_seq.as_ref().and_then(|a| a.seq(seq)) {
        rgb = pose::sample_key(a, time, age as f64, [1.; 3]);
    }
    let blend = if m.additive {
        FxBlend::Add
    } else {
        match m.blend {
            bf::ModelBlend::Opaque => FxBlend::Opaque,
            bf::ModelBlend::AlphaTest => FxBlend::AlphaKey,
            bf::ModelBlend::Blend => FxBlend::Alpha,
            bf::ModelBlend::Mod => FxBlend::Multiply,
            bf::ModelBlend::Mod2x => FxBlend::Mod2x,
        }
    };
    let mut b = batch(mesh.texture, blend);
    b.depth_write = !m.no_depth_write;
    b.depth_test = !m.no_depth_test;
    b.two_sided = m.two_sided;
    b.wrap_u = m.wrap_x;
    b.wrap_v = m.wrap_y;
    let uv_translation = m.uv_seq.as_ref().and_then(|a| a.seq(seq)).map_or_else(
        || {
            m.uv_anim
                .as_ref()
                .map_or([0.; 2], |a| a.sample(a.clock(time, age as f64)))
        },
        |a| pose::sample_key(a, time, age as f64, [0.; 2]),
    );
    let uv_rotation = m
        .uv_rot_seq
        .as_ref()
        .and_then(|a| a.seq(seq))
        .map_or([0., 0., 0., 1.], |a| {
            pose::sample_key(a, time, age as f64, [0., 0., 0., 1.])
        });
    let uv_scale = m
        .uv_scale_seq
        .as_ref()
        .and_then(|a| a.seq(seq))
        .map_or([1.; 2], |a| pose::sample_key(a, time, age as f64, [1.; 2]));
    let root = transform * pose::basis();
    for (n, p) in m.positions.iter().enumerate() {
        let p = Vec3::from(*p);
        let mut posed = Vec3::ZERO;
        if let (Some(joints), Some(weights)) = (m.joints.get(n), m.weights.get(n)) {
            for (j, w) in joints.iter().zip(weights) {
                if *w > 0. {
                    posed += palette
                        .get(*j as usize)
                        .copied()
                        .unwrap_or(Mat4::IDENTITY)
                        .transform_point3(p)
                        * *w;
                }
            }
        } else {
            posed = p;
        }
        let mut color = m.vertex_colors.get(n).copied().unwrap_or([1.; 4]);
        if m.rgb_anim.is_some() || m.rgb_seq.is_some() {
            color[..3].copy_from_slice(&rgb);
        }
        color[3] *= alpha;
        b.vertices.push(FxVertex {
            position: root.transform_point3(posed).to_array(),
            uv: bf::uv_transform(
                m.uvs.get(n).copied().unwrap_or([0.; 2]),
                uv_translation,
                uv_rotation,
                uv_scale,
            ),
            color,
        });
    }
    b.indices = m.indices.clone();
    Some(b)
}

pub fn simulate_trail(
    def: &RibbonEmitterDef,
    trail: &mut Trail,
    transform: Mat4,
    anim: u16,
    time: f32,
    dt: f32,
    emitting: bool,
) -> usize {
    trail.age += dt;
    for edge in &mut trail.edges {
        let gravity = def.gravity * ((edge.age + edge.age) + dt) * dt;
        edge.top.y += gravity;
        edge.bottom.y += gravity;
        edge.age += dt;
    }
    trail.edges.retain(|e| e.age < def.edge_lifetime);
    trail.visible = def.visible.as_ref().is_none_or(|v| v.at(anim, time));
    trail.head = None;
    if !emitting || !trail.visible {
        return 0;
    }
    let node = transform.transform_point3(Vec3::from(def.position));
    let axis = transform.transform_vector3(Vec3::Z).normalize_or(Vec3::Y);
    let above = def.height_above.sample_ms(trail.age * 1000.).max(0.);
    let below = def.height_below.sample_ms(trail.age * 1000.).max(0.);
    trail.head = Some((node + axis * above, node - axis * below));
    trail.fraction += def.edges_per_second * dt;
    let n = trail.fraction as usize;
    trail.fraction -= n as f32;
    let n = n.min(MAX_EDGES.saturating_sub(trail.edges.len()));
    for k in 0..n {
        trail.edges.push(Edge {
            top: node + axis * above,
            bottom: node - axis * below,
            age: dt * (n - 1 - k) as f32 / n as f32,
        });
    }
    n
}
pub fn ribbon_batch(r: &Ribbon, trail: &Trail) -> FxBatch {
    ribbon_batch_in_space(r, trail, Mat4::IDENTITY)
}
pub fn ribbon_batch_in_space(r: &Ribbon, trail: &Trail, storage: Mat4) -> FxBatch {
    let def = &r.source;
    let blend = match def.blend_mode {
        Some(3) => FxBlend::NoAlphaAdd,
        Some(4) => FxBlend::Add,
        Some(5) => FxBlend::Multiply,
        Some(6) => FxBlend::Mod2x,
        _ => particle_blend(def.blend),
    };
    let mut b = batch(r.texture, blend);
    if !trail.visible {
        return b;
    }
    let rgb = def.color.sample_ms(trail.age * 1000.);
    let color = [
        rgb[0],
        rgb[1],
        rgb[2],
        def.alpha.sample_ms(trail.age * 1000.).max(0.),
    ];
    let uv = cell_uv(
        def.tile_cols,
        def.tile_rows,
        def.tex_slot.min(
            def.tile_cols
                .max(1)
                .saturating_mul(def.tile_rows.max(1))
                .saturating_sub(1),
        ),
    );
    let pairs = trail
        .head
        .into_iter()
        .map(|(top, bottom)| {
            (
                storage.transform_point3(top),
                storage.transform_point3(bottom),
                0.,
            )
        })
        .chain(trail.edges.iter().rev().map(|e| {
            (
                storage.transform_point3(e.top),
                storage.transform_point3(e.bottom),
                (e.age / def.edge_lifetime).clamp(0., 1.),
            )
        }))
        .collect::<Vec<_>>();
    for pair in pairs.windows(2) {
        let u0 = uv[0][0] + (uv[1][0] - uv[0][0]) * pair[0].2;
        let u1 = uv[0][0] + (uv[1][0] - uv[0][0]) * pair[1].2;
        quad(
            &mut b,
            [pair[0].1, pair[1].1, pair[1].0, pair[0].0],
            [
                [u0, uv[0][1]],
                [u1, uv[0][1]],
                [u1, uv[2][1]],
                [u0, uv[2][1]],
            ],
            color,
        );
    }
    b
}

pub fn accumulate_emission(
    burst: bool,
    rate: f32,
    emitting: bool,
    scale: f32,
    dt: f32,
    accumulator: &mut f32,
    gate_prev: &mut bool,
) {
    if !emitting {
        *accumulator = 0.;
    }
    let rate = if emitting { rate.max(0.) } else { 0. };
    let gate = rate > 0.;
    if burst {
        if gate && !*gate_prev {
            *accumulator = (rate * scale).trunc();
        }
    } else if gate {
        *accumulator += rate * scale * dt;
    }
    *gate_prev = gate;
}

pub fn particle_quads(
    def: &ParticleEmitterDef,
    texture: usize,
    pool: &Pool,
    transform: Mat4,
    right: Vec3,
    up: Vec3,
    model_space: bool,
) -> FxBatch {
    particle_quads_in_space(
        def,
        texture,
        &pool.particles,
        transform,
        right,
        up,
        model_space,
        Mat4::IDENTITY,
        Vec3::ZERO,
        1.0,
    )
}

pub fn depth_order(depths: impl Iterator<Item = f32>) -> Vec<usize> {
    let below = |a: f32, b: f32| a.partial_cmp(&b).is_none_or(std::cmp::Ordering::is_lt);
    // Slot 0 is the heap's unused root parent.
    let mut heap: Vec<(f32, usize)> = vec![(0.0, usize::MAX)];
    for (i, depth) in depths.enumerate() {
        heap.push((depth, i));
        let mut at = heap.len() - 1;
        while at > 1 && !below(depth, heap[at >> 1].0) {
            heap[at] = heap[at >> 1];
            at >>= 1;
        }
        heap[at] = (depth, i);
    }
    let mut order = Vec::with_capacity(heap.len() - 1);
    while heap.len() > 1 {
        order.push(heap[1].1);
        let last = heap.pop().expect("a heap entry");
        let n = heap.len() - 1;
        if n == 0 {
            break;
        }
        let mut at = 1;
        while at <= n >> 1 {
            let mut child = at * 2;
            if child < n && !below(heap[child + 1].0, heap[child].0) {
                child += 1;
            }
            if !below(last.0, heap[child].0) {
                break;
            }
            heap[at] = heap[child];
            at = child;
        }
        heap[at] = last;
    }
    order
}
