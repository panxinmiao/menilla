//! Model-owned FX for hosts that already publish their actual animation palette.
//! Cold MPQ work belongs on the loading thread/Worker; this runtime never reads
//! assets or advances a second skeleton. Integration and drawing reuse the same
//! source kernels as the independent viewer.
use super::{
    EffectPolicy, FxFrame, FxTexture, NativeEmitterFrame, OwnerKind, SourceEffectFrame, geometry,
    kernel, lighting, model_key, pose, recursive, ride,
    simulation::{Pool, Trail, particle_batch, ribbon_batch, simulate_pool, simulate_trail},
};
use crate::runtime::scene_state::SourceSceneState;
use anyhow::{Context, Result, bail};
use benilla_formats::{self as bf, Chain};
use menilla_assets::source_wmo_portal::body::UnitRoomClaim;
use myth::prelude::{Mat4, NodeHandle, Vec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

pub const NATIVE_EFFECT_ASSETS_VERSION: u32 = 1;

/// Only sequence identifiers are needed for ribbon gates. Live time and bone
/// matrices come from NativeEmitterFrame, never a duplicate animation rig.
#[derive(Clone, Serialize, Deserialize)]
pub struct NativeEffectSequence {
    pub slot: usize,
    pub animation: u16,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NativeEffectModel {
    pub path: String,
    pub bounds: Option<bf::M2Bounds>,
    pub idle: Option<usize>,
    pub sequences: Vec<NativeEffectSequence>,
    pub emitters: Vec<kernel::Emitter>,
    pub ribbons: Vec<kernel::Ribbon>,
}

/// CPU-only, versioned loading-thread/Worker payload. The only geometry here is
/// an emitter's child model; owner meshes, bones and animation curves stay with
/// the model renderer. Texture indices are local to this payload.
#[derive(Clone, Serialize, Deserialize)]
pub struct NativeEffectAssets {
    pub version: u32,
    pub models: BTreeMap<String, NativeEffectModel>,
    pub textures: Vec<FxTexture>,
    pub texture_paths: Vec<String>,
    /// A recovered/supplemental model may render without its original MPQ M2.
    /// These owners are explicit omissions, not a request for a main-thread read.
    pub missing_models: Vec<String>,
}
impl Default for NativeEffectAssets {
    fn default() -> Self {
        Self {
            version: NATIVE_EFFECT_ASSETS_VERSION,
            models: BTreeMap::new(),
            textures: vec![FxTexture {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
                mipmaps: vec![],
            }],
            texture_paths: vec![String::new()],
            missing_models: vec![],
        }
    }
}
impl NativeEffectAssets {
    pub fn validate_transport(&self) -> Result<()> {
        if self.version != NATIVE_EFFECT_ASSETS_VERSION {
            bail!(
                "native effect payload version {} is unsupported",
                self.version
            );
        }
        if self.textures.len() != self.texture_paths.len() {
            bail!("native effect texture paths and pixels differ in length");
        }
        for (path, texture) in self.texture_paths.iter().zip(&self.textures) {
            let (mut width, mut height) = (texture.width, texture.height);
            if width == 0
                || height == 0
                || u64::from(width) * u64::from(height) * 4 != texture.rgba.len() as u64
            {
                bail!("invalid native effect texture {path}");
            }
            for mip in &texture.mipmaps {
                if width == 1 && height == 1 {
                    bail!("too many native effect mip levels for {path}");
                }
                width = (width / 2).max(1);
                height = (height / 2).max(1);
                if u64::from(width) * u64::from(height) * 4 != mip.len() as u64 {
                    bail!("invalid native effect mip for {path}");
                }
            }
        }
        let valid_texture = |id: usize| -> Result<()> {
            if id >= self.textures.len() {
                bail!("native effect texture index {id} is out of bounds");
            }
            Ok(())
        };
        for (key, model) in &self.models {
            if *key != model_key(&model.path) {
                bail!("native effect model key differs from its source path");
            }
            for emitter in &model.emitters {
                valid_texture(emitter.texture)?;
                for child in &emitter.children {
                    valid_texture(child.texture)?;
                }
                if let Some(geometry) = &emitter.geometry {
                    for mesh in &geometry.meshes {
                        valid_texture(mesh.texture)?;
                        if let Some(texture) = mesh.stage1_texture {
                            valid_texture(texture)?;
                        }
                    }
                }
            }
            for ribbon in &model.ribbons {
                valid_texture(ribbon.texture)?;
            }
        }
        Ok(())
    }
}

/// Invoke on a loading thread or Web Worker, including appearance/equipment
/// changes. Absent original owner M2s are recorded; a read failure for an
/// available source, malformed data and missing referenced emitter assets remain
/// actionable loading errors.
pub fn load_native_effect_assets(
    chain: &mut Chain,
    paths: &[String],
) -> Result<NativeEffectAssets> {
    let mut out = NativeEffectAssets::default();
    for source_path in paths {
        let path = bf::m2_file_name(source_path).context("native effect owner is not M2")?;
        let key = model_key(&path);
        if out.models.contains_key(&key) || out.missing_models.contains(&key) {
            continue;
        }
        if !chain.contains(&path) {
            out.missing_models.push(key);
            continue;
        }
        let bytes = chain
            .read(&path)
            .with_context(|| format!("native effect owner {path}"))?;
        let read = |path: &str| chain.read(path);
        let mut table = kernel::prepare::TextureTable {
            textures: &mut out.textures,
            paths: &mut out.texture_paths,
        };
        let mut emitters = Vec::new();
        for source in bf::parse_m2_particle_emitters(&bytes)? {
            if source.params.peak_lifespan() <= 0.
                || source.timing.peak_rate() <= 0.
                || (source.texture.is_none() && source.geometry_model.is_none())
            {
                continue;
            }
            emitters.push(kernel::prepare::emitter(&read, &read, &mut table, source)?);
        }
        let mut ribbons = Vec::new();
        for source in bf::parse_m2_ribbon_emitters(&bytes)? {
            if source.texture.is_none()
                || source.edges_per_second <= 0.
                || source.edge_lifetime <= 0.
            {
                continue;
            }
            ribbons.push(kernel::prepare::ribbon(&read, &mut table, source)?);
        }
        // Use the existing format parser on the worker, retaining only sequence
        // identity. Its bone/event curves are deliberately not serialized.
        let sequences: Vec<_> = if emitters.is_empty() && ribbons.is_empty() {
            vec![]
        } else {
            bf::parse_m2_animations(&bytes)
                .into_iter()
                .map(|a| NativeEffectSequence {
                    slot: a.seq_index,
                    animation: a.anim_id,
                })
                .collect()
        };
        let idle = sequences
            .iter()
            .find(|s| s.animation == 0)
            .or_else(|| sequences.first())
            .map(|s| s.slot);
        let bounds = if emitters.is_empty() && ribbons.is_empty() {
            None
        } else {
            Some(bf::parse_m2_bounds(&bytes)?)
        };
        out.models.insert(
            key,
            NativeEffectModel {
                path,
                bounds,
                idle,
                sequences,
                emitters,
                ribbons,
            },
        );
    }
    out.validate_transport()?;
    Ok(out)
}

struct Host {
    serial: u64,
    model: Arc<NativeEffectModel>,
    age: f32,
    pools: Vec<Pool>,
    trails: Vec<Trail>,
    rng: Vec<u32>,
    room: Option<UnitRoomClaim>,
    ride: Option<(NodeHandle, Mat4)>,
    births: u64,
    dropped: u64,
    visible: bool,
}

/// Parked model owners keep the original pools, RNG and clocks. This opaque
/// state borrows no scene or asset buffers; the same prepared runtime restores
/// it after a view transaction. Dropping it destroys those owners normally.
pub struct NativeHostState {
    hosts: BTreeMap<String, Host>,
}

/// CPU owner only. Its frames are merged into the caller's existing shared
/// texture bank and world passes, preserving one globally sorted effect lane.
pub struct NativeEffectsRuntime {
    models: BTreeMap<String, Arc<NativeEffectModel>>,
    texture_paths: Vec<String>,
    missing_models: Vec<String>,
    hosts: BTreeMap<String, Host>,
    serial: u64,
    density: f32,
    eye_size_scale: f32,
    far: FxFrame,
    near: FxFrame,
    last_far_batches: usize,
    last_near_batches: usize,
}
impl Default for NativeEffectsRuntime {
    fn default() -> Self {
        Self {
            models: BTreeMap::new(),
            texture_paths: vec![],
            missing_models: vec![],
            hosts: BTreeMap::new(),
            serial: 0,
            density: 1.,
            eye_size_scale: 1.,
            far: FxFrame::default(),
            near: FxFrame::default(),
            last_far_batches: 0,
            last_near_batches: 0,
        }
    }
}
impl NativeEffectsRuntime {
    /// Returns only newly added textures. Append these to the caller's native
    /// bank; output batches address that bank from index zero. Remap once when
    /// merging it into a larger shared GPU bank.
    pub fn ingest_assets(&mut self, assets: &NativeEffectAssets) -> Result<Vec<FxTexture>> {
        assets.validate_transport()?;
        let mut added = Vec::new();
        let mut remap = Vec::with_capacity(assets.textures.len());
        for (path, texture) in assets.texture_paths.iter().zip(&assets.textures) {
            let id = if let Some(id) = self
                .texture_paths
                .iter()
                .position(|p| p.eq_ignore_ascii_case(path))
            {
                id
            } else {
                let id = self.texture_paths.len();
                self.texture_paths.push(path.clone());
                added.push(texture.clone());
                id
            };
            remap.push(id);
        }
        for (key, model) in &assets.models {
            if self.models.contains_key(key) {
                continue;
            }
            let mut model = model.clone();
            for emitter in &mut model.emitters {
                emitter.texture = remap[emitter.texture];
                for child in &mut emitter.children {
                    child.texture = remap[child.texture];
                }
                if let Some(geometry) = &mut emitter.geometry {
                    for mesh in &mut geometry.meshes {
                        mesh.texture = remap[mesh.texture];
                        mesh.stage1_texture = mesh.stage1_texture.map(|id| remap[id]);
                    }
                }
            }
            for ribbon in &mut model.ribbons {
                ribbon.texture = remap[ribbon.texture];
            }
            self.models.insert(key.clone(), Arc::new(model));
        }
        for key in &assets.missing_models {
            if !self.models.contains_key(key) && !self.missing_models.contains(key) {
                self.missing_models.push(key.clone());
            }
        }
        self.missing_models
            .retain(|key| !self.models.contains_key(key));
        Ok(added)
    }
    pub fn set_density(&mut self, density: f32) {
        self.density = density.max(0.);
    }
    pub fn set_eye_size_scale(&mut self, scale: f32) {
        self.eye_size_scale = scale.max(0.);
    }
    /// A transport host may update a yaw-only ride frame without changing the
    /// simulation. Boarding/leaving uses the existing pool/trail re-expression.
    pub fn set_ride(&mut self, key: &str, ride: Option<(NodeHandle, Mat4)>) {
        if let Some(host) = self.hosts.get_mut(key) {
            host.ride = ride.map(|(id, world)| (id, ride::yaw_frame(world)));
        }
    }
    pub fn frames(&self) -> (&FxFrame, &FxFrame) {
        (&self.far, &self.near)
    }
    pub fn take_frames(&mut self) -> (FxFrame, FxFrame) {
        (
            std::mem::take(&mut self.far),
            std::mem::take(&mut self.near),
        )
    }
    pub fn clear_hosts(&mut self) {
        self.hosts.clear();
        self.clear_draw_frames();
    }

    /// Keep only actual live pane owners while a host clears its world/run.
    /// Missing owners still die; hidden owners keep their existing pools.
    pub fn retain_hosts(&mut self, keys: &[String]) {
        self.hosts.retain(|key, _| keys.contains(key));
        self.clear_draw_frames();
    }

    /// Move the current owners out without resampling or restarting anything.
    pub fn park_hosts(&mut self) -> NativeHostState {
        let hosts = std::mem::take(&mut self.hosts);
        self.clear_draw_frames();
        NativeHostState { hosts }
    }

    /// Replace a transaction's owners with the exact parked source state.
    pub fn restore_hosts(&mut self, state: NativeHostState) {
        self.hosts = state.hosts;
        self.serial = self.serial.max(
            self.hosts
                .values()
                .map(|host| host.serial)
                .max()
                .unwrap_or(0),
        );
        self.clear_draw_frames();
    }

    fn clear_draw_frames(&mut self) {
        self.far.batches.clear();
        self.near.batches.clear();
        self.last_far_batches = 0;
        self.last_near_batches = 0;
    }
    /// Call once after actual owner palettes and SourceSceneState are current.
    /// Missing owners are destroyed immediately; invisible owners freeze without
    /// catch-up. Doodads use free time while living models use visual time.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_frames(
        &mut self,
        frames: &[NativeEmitterFrame],
        dt: f32,
        free_dt: f32,
        source: &SourceSceneState,
        light: Option<&SourceEffectFrame>,
        eye: Vec3,
        target: Vec3,
        right: Vec3,
        up: Vec3,
        ground: &dyn Fn(Vec3) -> Option<f32>,
    ) -> Result<()> {
        self.far.batches.clear();
        self.near.batches.clear();
        self.last_far_batches = 0;
        self.last_near_batches = 0;
        let routing = kernel::routing::RoutingFrame::new(source);
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        // Validate the complete same-frame source set before advancing any pool.
        // A missing worker result is an integration error, never a synchronous
        // MPQ fallback or a partially advanced native frame.
        let mut prepared = Vec::new();
        for frame in frames {
            let key = model_key(&frame.source);
            let Some(model) = self.models.get(&key).cloned() else {
                if self.missing_models.contains(&key) {
                    continue;
                }
                bail!(
                    "native effect owner {} was not prepared by the loading worker",
                    frame.source
                );
            };
            if model.emitters.is_empty() && model.ribbons.is_empty() {
                continue;
            }
            prepared.push((frame, model));
        }
        let live_keys: HashSet<_> = prepared
            .iter()
            .map(|(frame, _)| frame.key.as_str())
            .collect();
        self.hosts.retain(|key, _| live_keys.contains(key.as_str()));
        // The depth/rung sort below is stable, so equal-depth owner blocks must
        // arrive in their existing creation order, as in EffectsRuntime.
        prepared.sort_by_key(|(frame, model)| {
            self.hosts
                .get(&frame.key)
                .filter(|host| host.model.path == model.path)
                .map_or(u64::MAX, |host| host.serial)
        });
        for (frame, model) in prepared {
            if self
                .hosts
                .get(&frame.key)
                .is_some_and(|h| h.model.path != model.path)
            {
                self.hosts.remove(&frame.key);
            }
            let host = self.hosts.entry(frame.key.clone()).or_insert_with(|| {
                self.serial = self.serial.wrapping_add(1);
                let translation = frame.model.w_axis.truncate();
                let seed = (translation.x.to_bits()
                    ^ translation.y.to_bits().rotate_left(11)
                    ^ translation.z.to_bits().rotate_left(22))
                .wrapping_mul(0x9e3779b9)
                    | 1;
                Host {
                    serial: self.serial,
                    pools: model.emitters.iter().map(|_| Pool::default()).collect(),
                    trails: model.ribbons.iter().map(|_| Trail::default()).collect(),
                    rng: vec![seed; model.emitters.len()],
                    model,
                    age: 0.,
                    room: None,
                    ride: None,
                    births: 0,
                    dropped: 0,
                    visible: false,
                }
            });
            let (mut policy, room) = if let Some(routing) = &routing {
                let (policy, room, _) = routing.policy(
                    frame.model,
                    host.model.bounds.as_ref(),
                    host.room.as_ref(),
                    host.serial as u32,
                )?;
                (policy, Some(room))
            } else {
                (EffectPolicy::default(), None)
            };
            host.room = room;
            policy.visible &= frame.visible;
            policy.alpha *= frame.alpha;
            policy.committed_light = frame.committed;
            host.visible = policy.visible && policy.alpha > 0.;
            if !policy.visible || policy.alpha <= 0. {
                continue;
            }
            let model = &host.model;
            let center = model.bounds.map_or(Vec3::ZERO, |b| {
                pose::basis()
                    .transform_point3((Vec3::from(b.bbox_min) + Vec3::from(b.bbox_max)) * 0.5)
            });
            let center = frame.model.transform_point3(center);
            let seq = frame.playing.map(|p| p.0).or(model.idle);
            let dt = if frame.kind == OwnerKind::Doodad {
                free_dt
            } else {
                dt
            }
            .max(0.);
            let bone = |index: u16| {
                frame
                    .bones
                    .get(usize::from(index))
                    .copied()
                    .flatten()
                    .unwrap_or(frame.model * pose::basis())
            };
            if dt > 0. {
                host.age += dt;
                let time = frame.playing.map_or(host.age, |p| p.1);
                let density =
                    self.density * (1. - (center.distance(eye) - 50.) * 0.02).clamp(0.25, 1.);
                let mut budget = usize::MAX;
                for (index, emitter) in model.emitters.iter().enumerate() {
                    let transform = bone(emitter.source.bone);
                    let pool = &mut host.pools[index];
                    recursive::prepare(pool, emitter, host.rng[index]);
                    ride::retarget_pool(
                        pool,
                        if emitter.source.model_space() {
                            None
                        } else {
                            host.ride
                        },
                    );
                    let placement = if emitter.source.model_space() {
                        transform
                    } else {
                        pool.ride.matrix().inverse() * transform
                    };
                    let (births, dropped) = simulate_pool(
                        &emitter.source,
                        pool,
                        placement,
                        seq,
                        time,
                        host.age,
                        dt,
                        true,
                        &mut host.rng[index],
                        &mut budget,
                        ground,
                        density,
                    );
                    host.births += births as u64;
                    host.dropped += dropped as u64;
                    let (births, dropped) = recursive::simulate(
                        emitter,
                        pool,
                        placement,
                        host.age,
                        dt,
                        true,
                        &mut budget,
                        density,
                    );
                    host.births += births as u64;
                    host.dropped += dropped as u64;
                }
                let animation = seq
                    .and_then(|slot| model.sequences.iter().find(|s| s.slot == slot))
                    .map_or(0, |s| s.animation);
                for (index, ribbon) in model.ribbons.iter().enumerate() {
                    let transform = if frame.equipment {
                        frame.model * pose::basis()
                    } else {
                        bone(ribbon.source.bone)
                    };
                    let trail = &mut host.trails[index];
                    ride::retarget_trail(trail, host.ride);
                    let placement = trail.ride.matrix().inverse() * transform;
                    simulate_trail(&ribbon.source, trail, placement, animation, time, dt, true);
                }
            }
            let output = if policy.far_side_of_water {
                &mut self.far
            } else {
                &mut self.near
            };
            let start = output.batches.len();
            for (emitter, pool) in model.emitters.iter().zip(&host.pools) {
                let transform = bone(emitter.source.bone);
                if let Some(geometry) = &emitter.geometry {
                    geometry::append(
                        geometry,
                        &emitter.source,
                        pool,
                        transform,
                        eye,
                        light,
                        output,
                    );
                } else {
                    let mut batch = particle_batch(
                        emitter,
                        pool,
                        transform,
                        right,
                        up,
                        eye,
                        self.eye_size_scale,
                    );
                    lighting::quad_light(&mut batch, emitter.source.lit, policy.committed_light);
                    lighting::particle_fog(&mut batch, emitter.source.flags, emitter.source.blend);
                    if !batch.vertices.is_empty() {
                        output.batches.push(batch);
                    }
                }
                recursive::append(
                    emitter,
                    pool,
                    transform,
                    right,
                    up,
                    eye,
                    self.eye_size_scale,
                    light.is_some(),
                    policy.committed_light,
                    output,
                );
            }
            for (ribbon, trail) in model.ribbons.iter().zip(&host.trails) {
                let mut batch = ribbon_batch(ribbon, trail);
                lighting::particle_fog(&mut batch, 0, ribbon.source.blend);
                if !batch.vertices.is_empty() {
                    output.batches.push(batch);
                }
            }
            let reach = model.bounds.map_or(0., |b| b.vert_max_from_origin);
            let sort_key = -(frame.model.w_axis.truncate() - eye).dot(forward)
                + bf::owner_last_rung(reach * frame.model.x_axis.truncate().length());
            for batch in &mut output.batches[start..] {
                batch.owner_sort_key = Some(sort_key);
                for vertex in &mut batch.vertices {
                    vertex.color[3] *= policy.alpha;
                }
            }
        }
        self.far.batches.sort_by(|a, b| {
            a.owner_sort_key
                .unwrap_or(0.)
                .total_cmp(&b.owner_sort_key.unwrap_or(0.))
        });
        self.near.batches.sort_by(|a, b| {
            a.owner_sort_key
                .unwrap_or(0.)
                .total_cmp(&b.owner_sort_key.unwrap_or(0.))
        });
        self.last_far_batches = self.far.batches.len();
        self.last_near_batches = self.near.batches.len();
        Ok(())
    }
    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"models":self.models.len(), "hosts":self.hosts.len(),
            "textures":self.texture_paths.len(), "missing_models":self.missing_models,
            "live_particles":self.hosts.values().flat_map(|h| &h.pools).map(|p| recursive::live_count(&p.shared)).sum::<usize>(),
            "ribbon_edges":self.hosts.values().flat_map(|h| &h.trails).map(|t| t.edges.len()).sum::<usize>(),
            "births":self.hosts.values().map(|h|h.births).sum::<u64>(),
            "emission_deferred":self.hosts.values().map(|h|h.dropped).sum::<u64>(),
            "draw_batches":self.last_far_batches+self.last_near_batches,
            "far_batches":self.last_far_batches,"near_batches":self.last_near_batches,
            "visible_owners":self.hosts.values().filter(|h|h.visible).count(),
            "owners":self.hosts.iter().take(16).map(|(key,h)| serde_json::json!({
                "key":key,"source":h.model.path,"visible":h.visible,"age":h.age,
                "particles":h.pools.iter().map(|p|recursive::live_count(&p.shared)).sum::<usize>(),
                "ribbon_edges":h.trails.iter().map(|t|t.edges.len()).sum::<usize>(),
                "births":h.births
            })).collect::<Vec<_>>()})
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    // An already-live owner: this test exercises ownership, not an emitter
    // parser or a second particle simulator.
    fn live_host(serial: u64, age: f32) -> Host {
        let mut pool = Pool::default();
        pool.fraction = 0.625;
        pool.particles.push(kernel::Particle {
            position: Vec3::new(1., 2., 3.),
            velocity: Vec3::Y,
            age: 0.375,
            life: 2.,
            phase: 7,
            fresh: false,
            rotation: myth::prelude::Quat::IDENTITY,
            angular_velocity: Vec3::ZERO,
        });
        Host {
            serial,
            model: Arc::new(NativeEffectModel {
                path: "pane.m2".into(),
                bounds: None,
                idle: None,
                sequences: vec![],
                emitters: vec![],
                ribbons: vec![],
            }),
            age,
            pools: vec![pool],
            trails: vec![],
            rng: vec![0x9123],
            room: None,
            ride: None,
            births: 9,
            dropped: 2,
            visible: false,
        }
    }

    #[test]
    fn parked_pane_preserves_live_pool_and_progress_while_world_owners_are_reclaimed() {
        let mut runtime = NativeEffectsRuntime::default();
        runtime.hosts.insert("pane".into(), live_host(3, 4.5));
        runtime.hosts.insert("world".into(), live_host(4, 8.));
        runtime.serial = 4;
        let allocation = runtime.hosts["pane"].pools[0].particles.as_ptr();
        runtime.retain_hosts(&["pane".into()]);
        assert!(!runtime.hosts.contains_key("world"));
        let parked = runtime.park_hosts();
        assert!(runtime.hosts.is_empty());
        // A different scene can run, then be discarded on rollback.
        runtime.hosts.insert("new scene".into(), live_host(12, 1.));
        runtime.serial = 12;
        runtime.restore_hosts(parked);
        assert_eq!(runtime.hosts.len(), 1);
        let resumed = &runtime.hosts["pane"];
        assert_eq!(resumed.age, 4.5);
        assert_eq!(resumed.births, 9);
        assert_eq!(resumed.rng, [0x9123]);
        assert_eq!(resumed.pools[0].particles.as_ptr(), allocation);
        assert_eq!(resumed.pools[0].particles[0].age, 0.375);
        assert_eq!(resumed.pools[0].fraction, 0.625);
        assert_eq!(runtime.serial, 12);
    }
}
