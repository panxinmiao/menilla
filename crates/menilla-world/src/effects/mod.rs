//! Model-owned source particles and ribbons. No game rules, skills or content tables.
//! CPU kernels and the gamma HDR stream are reused from the existing Myth port;
//! sequence gates, draw-set freezing and sort laws follow the pinned upstream.
pub mod aura_state;
pub mod blood;
pub mod chain;
pub mod client;
pub mod dynamic_object;
pub mod emit;
mod equipment;
mod geometry;
pub mod host;
pub mod kernel;
pub mod lighting;
pub mod missile;
pub mod native;
pub mod pose;
mod preparation;
mod recursive;
pub mod release;
mod ride;
mod simulation;
pub use preparation::PreparedModelEffects;
#[cfg(test)]
mod tests;
pub mod weapon_trail;

use anyhow::{Context, Result};
use benilla_formats::{
    self as bf, Chain, ParticleEmitterDef, RenderSubmesh, RibbonEmitterDef, Skeleton,
};
pub use lighting::{SourceEffectFrame, SourceEffectMaterial};
pub use menilla_assets::effects::{
    FxBatch, FxBlend, FxFrame, FxLighting, FxTexture, FxVertex, WowEffectPass,
};
use menilla_assets::{PublishedModel, SharedSceneClock};
use myth::{
    prelude::*,
    scene::{BehaviorContext, BehaviorMetadata, BehaviorOwner, BehaviorPhase, BehaviorResult},
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use simulation::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use kernel::Ribbon;
use kernel::{Emitter, Mesh};
struct Model {
    path: String,
    skeleton: Skeleton,
    clips: Vec<menilla_assets::ModelClip>,
    idle: Option<usize>,
    emitters: Vec<Emitter>,
    ribbons: Vec<Ribbon>,
    radius: f32,
    center: Vec3,
    reach: f32,
    source: Option<Arc<kernel::Model>>,
    equipment: Vec<equipment::EquipmentTemplate>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerKind {
    #[default]
    Model,
    /// Placed world props take the source bound-sphere frustum/fade verdict.
    Doodad,
    Equipment,
}

/// The world supplies the same room/fade/light/water verdict as the owning model.
/// A culled owner freezes its pools without catch-up; destruction frees them.
#[derive(Clone, Copy, Debug)]
pub struct EffectPolicy {
    pub visible: bool,
    pub alpha: f32,
    pub committed_light: Option<[f32; 3]>,
    pub far_side_of_water: bool,
}
impl Default for EffectPolicy {
    fn default() -> Self {
        Self {
            visible: true,
            alpha: 1.,
            committed_light: None,
            far_side_of_water: false,
        }
    }
}

struct Host {
    serial: u64,
    model: Arc<Model>,
    world: Mat4,
    bones: Vec<Mat4>,
    playing: Option<(usize, f32)>,
    kind: OwnerKind,
    age: f32,
    visible: bool,
    policy: EffectPolicy,
    pools: Vec<Pool>,
    trails: Vec<Trail>,
    rng: Vec<u32>,
    births: u64,
    dropped: u64,
    ride: Option<NodeHandle>,
    equipment: Option<equipment::EquipmentOwner>,
    palette: Vec<Mat4>,
}
/// Source event payload and the current-palette callback position. The audio/event
/// host consumes these after Engine::update; identifiers and DBC ids stay upstream.
#[derive(Clone, Debug)]
pub struct ModelEffectEvent {
    pub root: NodeHandle,
    pub model: String,
    pub event: bf::AnimEvent,
    pub world_position: Vec3,
}
struct State {
    hosts: HashMap<NodeHandle, Host>,
    serial: u64,
    density: f32,
    ground: Arc<dyn Fn(Vec3) -> Option<f32> + Send + Sync>,
    events: Vec<ModelEffectEvent>,
    source_origin: Vec3,
}
impl Default for State {
    fn default() -> Self {
        Self {
            hosts: HashMap::new(),
            serial: 0,
            density: 1.,
            ground: Arc::new(|_| None),
            events: Vec::new(),
            source_origin: Vec3::ZERO,
        }
    }
}

/// Resource owner and renderer for all model-attached effects in one source world.
pub struct EffectsRuntime {
    models: BTreeMap<String, Arc<Model>>,
    textures: Vec<FxTexture>,
    texture_paths: Vec<String>,
    uploaded: usize,
    state: Arc<Mutex<State>>,
    pass: WowEffectPass,
    far_pass: WowEffectPass,
    light: Option<SourceEffectFrame>,
    latest_frame: FxFrame,
    latest_far: FxFrame,
    groups: Vec<client::DrawGroup>,
    view_projection: Mat4,
    eye_size_scale: f32,
    deferred_publication: bool,
    publication_dirty: bool,
    publication_count: u64,
    frame_publications: u32,
}
impl Default for EffectsRuntime {
    fn default() -> Self {
        Self {
            models: BTreeMap::new(),
            textures: vec![FxTexture {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
                mipmaps: vec![],
            }],
            texture_paths: vec![String::new()],
            uploaded: 0,
            state: Arc::new(Mutex::new(State::default())),
            pass: WowEffectPass::new(vec![]),
            far_pass: WowEffectPass::new(vec![]),
            light: None,
            latest_frame: FxFrame::default(),
            latest_far: FxFrame::default(),
            groups: Vec::new(),
            view_projection: Mat4::IDENTITY,
            eye_size_scale: 1.,
            deferred_publication: false,
            publication_dirty: false,
            publication_count: 0,
            frame_publications: 0,
        }
    }
}

fn model_key(path: &str) -> String {
    bf::m2_file_name(path)
        .unwrap_or_else(|| path.to_owned())
        .to_ascii_lowercase()
}
fn published_key(model: &PublishedModel) -> String {
    // Different wardrobes share an M2 path but carry different attached models and glows.
    format!("{}:{:?}", model_key(&model.path), model.handle)
}
impl EffectsRuntime {
    /// Source DrawFrame::size_scale: FrameXML's star units, world default 1.
    /// The authored instance-size flag still selects placement.scale.x instead.
    pub fn set_eye_size_scale(&mut self, scale: f32) {
        self.eye_size_scale = scale;
    }
    pub fn set_source_origin(&self, origin: Vec3) {
        self.state.lock().source_origin = origin;
    }
    pub fn set_ground(&mut self, query: impl Fn(Vec3) -> Option<f32> + Send + Sync + 'static) {
        self.state.lock().ground = Arc::new(query);
    }
    pub fn set_density(&mut self, density: f32) {
        self.state.lock().density = density.clamp(0., 1.);
    }
    pub fn set_policy(&self, root: NodeHandle, policy: EffectPolicy) {
        if let Some(host) = self.state.lock().hosts.get_mut(&root) {
            host.policy = policy;
        }
    }
    pub(crate) fn set_room_policies(&self, rooms: &crate::interior::WorldRooms) {
        let mut state = self.state.lock();
        for (&root, host) in &mut state.hosts {
            // A host without a room binding retains its own current policy,
            // including equipment owners whose wearer supplies inheritance.
            if let Some(policy) = rooms.effect_policy(root) {
                host.policy = policy;
            }
        }
    }
    /// The world copies the owner's source move-base, including equipment inheritance.
    pub fn set_ride(&self, root: NodeHandle, transport: Option<NodeHandle>) {
        if let Some(host) = self.state.lock().hosts.get_mut(&root) {
            host.ride = transport;
        }
    }
    pub fn take_events(&self) -> Vec<ModelEffectEvent> {
        std::mem::take(&mut self.state.lock().events)
    }
    pub fn has_owner(&self, root: NodeHandle) -> bool {
        self.state.lock().hosts.contains_key(&root)
    }
    pub fn owners(&self) -> Vec<NodeHandle> {
        self.state.lock().hosts.keys().copied().collect()
    }
    #[cfg(test)]
    pub(crate) fn owner_clock(&self, root: NodeHandle) -> Option<(u64, f32)> {
        self.state
            .lock()
            .hosts
            .get(&root)
            .map(|host| (host.serial, host.age))
    }

    pub fn register_model(&mut self, chain: &Chain, published: &PublishedModel) -> Result<()> {
        if self.models.contains_key(&published_key(published)) {
            return Ok(());
        }
        let prepared = PreparedModelEffects::read_published(chain, published)?;
        self.register_prepared_model(published, &prepared)
    }

    /// Register after PublishedModel::attach_runtime, so same-frame palette writers precede it.
    pub fn attach(
        &self,
        scene: &mut Scene,
        root: NodeHandle,
        camera: NodeHandle,
        published: &PublishedModel,
        clock: SharedSceneClock,
        kind: OwnerKind,
    ) -> Result<usize> {
        let Some(model) = self.models.get(&published_key(published)).cloned() else {
            return Ok(0);
        };
        // Effects read an emitter, ribbon or fired event's attachment. The normal
        // scene animator already updates the rest of the skeleton.
        let used: BTreeSet<_> = model
            .emitters
            .iter()
            .map(|e| e.source.bone)
            .chain(model.ribbons.iter().map(|r| r.source.bone))
            .chain(
                model
                    .clips
                    .iter()
                    .flat_map(|c| c.events.iter().map(|e| e.bone)),
            )
            .collect();
        let mut pending = vec![root];
        let mut joint_nodes = HashMap::new();
        while let Some(node) = pending.pop() {
            if let Some(n) = scene.node(node) {
                pending.extend_from_slice(n.children());
            }
            if let Some(i) = scene
                .name(node)
                .and_then(|n| n.strip_prefix("m2_bone_"))
                .and_then(|i| i.parse::<usize>().ok())
            {
                joint_nodes.insert(i, node);
            }
        }
        let joints = used
            .into_iter()
            .filter_map(|bone| {
                let index = usize::from(bone);
                let source = model.skeleton.bones.get(index)?;
                Some(EffectJoint {
                    index,
                    node: joint_nodes.get(&index).copied(),
                    inverse_pivot: Mat4::from_translation(-Vec3::from(source.pivot)),
                })
            })
            .collect();
        let mut state = self.state.lock();
        if state.hosts.contains_key(&root) {
            return Ok(0);
        }
        state.serial = state.serial.wrapping_add(1);
        let serial = state.serial;
        let translation = scene
            .world_transform(root)
            .map_or(Vec3::ZERO, |m| m.translation.into());
        let seed = (translation.x.to_bits()
            ^ translation.y.to_bits().rotate_left(11)
            ^ translation.z.to_bits().rotate_left(22))
        .wrapping_mul(0x9e3779b9)
            | 1;
        let count = model.emitters.len() + model.ribbons.len();
        state.hosts.insert(
            root,
            Host {
                serial,
                world: Mat4::IDENTITY,
                bones: vec![],
                playing: None,
                kind,
                age: 0.,
                visible: false,
                policy: EffectPolicy::default(),
                pools: model.emitters.iter().map(|_| Pool::default()).collect(),
                trails: model.ribbons.iter().map(|_| Trail::default()).collect(),
                rng: vec![seed; model.emitters.len()],
                births: 0,
                dropped: 0,
                ride: None,
                model,
                equipment: None,
                palette: Vec::new(),
            },
        );
        drop(state);
        let mut metadata = BehaviorMetadata::new(format!("menilla-model-effects-{root:?}"));
        metadata.owner = BehaviorOwner::Node(root);
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene.add_behavior(
            metadata,
            OwnerEffects {
                state: self.state.clone(),
                root,
                camera,
                joints,
                clock: clock.clone(),
                last_clock: clock.get(),
            },
        )?;
        self.rebind_equipment(scene, root, camera, published, clock)?;
        Ok(count)
    }

    /// Called before the world pass is composed, after the engine's one animation update.
    pub fn prepare_frame(
        &mut self,
        view_projection: Mat4,
        eye: Vec3,
        target: Vec3,
        light: Option<SourceEffectFrame>,
    ) {
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        let right = forward.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(forward).normalize_or(Vec3::Y);
        self.prepare_frame_with_axes(view_projection, eye, target, right, up, light);
    }
    /// Portrait/FrameXML cameras retain their own source basis, including poles.
    pub fn prepare_frame_with_axes(
        &mut self,
        view_projection: Mat4,
        eye: Vec3,
        target: Vec3,
        right: Vec3,
        up: Vec3,
        light: Option<SourceEffectFrame>,
    ) {
        if self.uploaded < self.textures.len() {
            self.pass
                .extend_textures(self.textures[self.uploaded..].iter().cloned());
            self.far_pass
                .extend_textures(self.textures[self.uploaded..].iter().cloned());
            self.uploaded = self.textures.len();
        }
        let mut groups = Vec::new();
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        let state = self.state.lock();
        // publish_groups orders the complete set, including independent spell owners.
        for host in state
            .hosts
            .values()
            .filter(|h| h.visible && h.policy.alpha > 0.)
        {
            let mut group = FxFrame::default();
            let frame = &mut group;
            let start = frame.batches.len();
            if let Some(source) = &host.model.source {
                let sequence = host.playing.map(|p| p.0).or(host.model.idle);
                let time = host.playing.map_or(host.age, |p| p.1);
                for mesh in &source.meshes {
                    if let Some(mut batch) = kernel::mesh_batch(
                        mesh,
                        &host.palette,
                        host.world,
                        sequence,
                        time,
                        host.age,
                    ) {
                        lighting::model_mesh_light(
                            &mut batch,
                            mesh,
                            &host.palette,
                            host.world,
                            sequence,
                            time,
                            host.age,
                            light.as_ref(),
                            None,
                        );
                        frame.batches.push(batch);
                    }
                }
            }
            for (emitter, pool) in host.model.emitters.iter().zip(&host.pools) {
                let transform = bone_frame(host, emitter.source.bone);
                if let Some(geometry) = &emitter.geometry {
                    geometry::append(
                        geometry,
                        &emitter.source,
                        pool,
                        transform,
                        eye,
                        light.as_ref(),
                        frame,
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
                    lighting::quad_light(
                        &mut batch,
                        emitter.source.lit,
                        host.policy.committed_light,
                    );
                    lighting::particle_fog(&mut batch, emitter.source.flags, emitter.source.blend);
                    if !batch.vertices.is_empty() {
                        frame.batches.push(batch);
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
                    host.policy.committed_light,
                    frame,
                );
            }
            for (ribbon, trail) in host.model.ribbons.iter().zip(&host.trails) {
                let mut batch = ribbon_batch(ribbon, trail);
                lighting::particle_fog(&mut batch, 0, ribbon.source.blend);
                if !batch.vertices.is_empty() {
                    frame.batches.push(batch);
                }
            }
            for batch in &mut frame.batches[start..] {
                for vertex in &mut batch.vertices {
                    vertex.color[3] *= host.policy.alpha;
                }
            }
            if group.batches.is_empty() {
                continue;
            }
            groups.push(client::DrawGroup {
                depth: -(host.world.w_axis.truncate() - eye).dot(forward)
                    + bf::owner_last_rung(host.model.reach * host.world.x_axis.truncate().length()),
                serial: host.serial,
                far: host.policy.far_side_of_water,
                frame: group,
            });
        }
        drop(state);
        self.pass
            .set_source_light_with_up(light.as_ref().map(|l| &l.header), eye, target, up);
        self.far_pass
            .set_source_light_with_up(light.as_ref().map(|l| &l.header), eye, target, up);
        self.groups = groups;
        self.view_projection = view_projection;
        self.light = light;
        self.publish_or_defer();
    }
    pub fn begin_deferred_frame(&mut self) {
        self.deferred_publication = true;
        self.publication_dirty = false;
        self.frame_publications = 0;
    }
    pub fn finish_deferred_frame(&mut self) {
        self.deferred_publication = false;
        if std::mem::take(&mut self.publication_dirty) {
            self.publish_groups();
        }
    }
    fn publish_or_defer(&mut self) {
        if self.deferred_publication {
            self.publication_dirty = true;
        } else {
            self.publish_groups();
        }
    }
    fn publish_groups(&mut self) {
        self.publication_count += 1;
        self.frame_publications += 1;
        self.groups.sort_by(|a, b| {
            a.depth
                .total_cmp(&b.depth)
                .then_with(|| a.serial.cmp(&b.serial))
        });
        let (mut far, mut near) = (FxFrame::default(), FxFrame::default());
        for group in &self.groups {
            if group.far {
                far.batches.extend(group.frame.batches.iter().cloned());
            } else {
                near.batches.extend(group.frame.batches.iter().cloned());
            }
        }
        self.pass
            .set_frame(&near, self.view_projection.to_cols_array_2d());
        self.far_pass
            .set_frame(&far, self.view_projection.to_cols_array_2d());
        self.latest_frame = near;
        self.latest_far = far;
    }
    /// One source effect draw heap, including independent spell owners.
    pub fn append_client_groups(&mut self, groups: Vec<client::DrawGroup>) {
        if self.uploaded < self.textures.len() {
            self.pass
                .extend_textures(self.textures[self.uploaded..].iter().cloned());
            self.far_pass
                .extend_textures(self.textures[self.uploaded..].iter().cloned());
            self.uploaded = self.textures.len();
        }
        self.groups.extend(groups);
        self.publish_or_defer();
    }
    pub fn reserve_owner_serial(&self) -> u64 {
        let mut state = self.state.lock();
        state.serial = state.serial.wrapping_add(1);
        state.serial
    }
    /// A worker's local texture bank joins the same two HDR passes by actual path.
    pub fn merge_client_textures(
        &mut self,
        paths: &[String],
        textures: &[FxTexture],
    ) -> Vec<usize> {
        paths
            .iter()
            .zip(textures)
            .map(|(path, texture)| {
                if let Some(at) = self
                    .texture_paths
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case(path))
                {
                    at
                } else {
                    let at = self.textures.len();
                    self.textures.push(texture.clone());
                    self.texture_paths.push(path.clone());
                    at
                }
            })
            .collect()
    }
    pub fn pass(&mut self) -> &mut WowEffectPass {
        &mut self.pass
    }
    pub fn far_pass(&mut self) -> &mut WowEffectPass {
        &mut self.far_pass
    }
    /// Disjoint streams can be borrowed for one render-graph lifetime.
    pub fn passes(&mut self) -> (&mut WowEffectPass, &mut WowEffectPass) {
        (&mut self.far_pass, &mut self.pass)
    }
    pub fn frame(&self) -> &FxFrame {
        &self.latest_frame
    }
    pub fn far_frame(&self) -> &FxFrame {
        &self.latest_far
    }
    pub fn stats(&self) -> Value {
        let state = self.state.lock();
        json!({"models":self.models.len(),"model_paths":self.models.values().map(|m|m.path.as_str()).collect::<Vec<_>>(),"hosts":state.hosts.len(),"textures":self.texture_paths,
            "geometry_models":self.models.values().flat_map(|m|&m.emitters).filter_map(|e|e.geometry.as_ref().map(|g|g.path.as_str())).collect::<Vec<_>>(),
            "live_particles":state.hosts.values().flat_map(|h|&h.pools).map(|pool| recursive::live_count(&pool.shared)).sum::<usize>(),
            "ribbon_edges":state.hosts.values().flat_map(|h|&h.trails).map(|t|t.edges.len()).sum::<usize>(),
            "births":state.hosts.values().map(|h|h.births).sum::<u64>(),"emission_deferred":state.hosts.values().map(|h|h.dropped).sum::<u64>(),"pending_model_events":state.events.len(),
            "equipment_owners":equipment::stats(&state),
            "draw_publications":self.publication_count,"frame_publications":self.frame_publications,
            "draw_batches":self.latest_frame.batches.len()+self.latest_far.batches.len(),"gpu":self.pass.stats(),"far_gpu":self.far_pass.stats(),
            "owner_loss":"Free; node-owned behavior releases pools on source destruction", "clock":"after current palette; culled model freezes without catch-up"})
    }
}

fn bone_frame(host: &Host, bone: u16) -> Mat4 {
    host.bones
        .get(usize::from(bone))
        .copied()
        .unwrap_or(host.world * pose::basis())
}
struct OwnerEffects {
    state: Arc<Mutex<State>>,
    root: NodeHandle,
    camera: NodeHandle,
    joints: Vec<EffectJoint>,
    clock: SharedSceneClock,
    last_clock: f64,
}
struct EffectJoint {
    index: usize,
    node: Option<NodeHandle>,
    inverse_pivot: Mat4,
}
impl Drop for OwnerEffects {
    fn drop(&mut self) {
        self.state.lock().hosts.remove(&self.root);
    }
}
impl SceneLogic for OwnerEffects {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        let now = self.clock.get();
        let dt = (now - self.last_clock).max(0.) as f32;
        self.last_clock = now;
        if context.scene().node(self.root).is_none() || context.scene().node(self.camera).is_none()
        {
            return Ok(());
        }
        let mut state = self.state.lock();
        let source_origin = state.source_origin;
        let density = state.density;
        let inherited = state
            .hosts
            .get(&self.root)
            .and_then(|h| h.equipment.as_ref())
            .and_then(|e| state.hosts.get(&e.wearer))
            .map(|h| (h.policy, h.ride));
        let State {
            hosts,
            serial,
            ground,
            ..
        } = &mut *state;
        let Some(host) = hosts.get_mut(&self.root) else {
            return Ok(());
        };
        if let Some((policy, ride)) = inherited {
            host.policy = policy;
            host.ride = ride;
        }
        let attached = equipment::enabled(host, serial);
        host.visible = false;
        if !attached || !host.policy.visible || !(host.policy.alpha > 0.) {
            return Ok(());
        }
        let mut ancestor = Some(self.root);
        for _ in 0..64 {
            let Some(handle) = ancestor else { break };
            let Some(node) = context.scene().node(handle).filter(|node| node.visible) else {
                return Ok(());
            };
            ancestor = node.parent();
        }
        // One current-matrix read flushes preceding animation/billboard edits.
        // This callback only reads the scene after that boundary.
        let Some(root_world) = context.world_transform(self.root).map(Mat4::from) else {
            return Ok(());
        };
        let scene = context.scene();
        let Some(camera_world) = scene.world_transform(self.camera) else {
            return Ok(());
        };
        let eye: Vec3 = camera_world.translation.into();
        host.world = root_world;
        let center = root_world.transform_point3(host.model.center);
        let radius = host.model.radius * root_world.x_axis.truncate().length();
        let forward = -camera_world
            .transform_vector3(Vec3::Z)
            .normalize_or(Vec3::Z);
        let camera = scene.camera(self.camera);
        let in_view = camera.is_none_or(|c| {
            let far = c.far();
            let lateral = host.kind != OwnerKind::Doodad
                || c.unjittered_view_projection_for_world(&camera_world)
                    .is_some_and(|vp| {
                        myth::scene::Frustum::from_matrix(vp).intersects_sphere(center, radius)
                    });
            (center - eye).dot(forward) - radius <= far && lateral
        });
        if !in_view {
            return Ok(());
        }
        host.visible = true;
        host.age += dt;
        if host.equipment.is_some() {
            equipment::sample(host, eye, eye - camera_world.transform_vector3(Vec3::Z));
        } else {
            let basis = pose::basis();
            let fallback = root_world * basis;
            host.bones
                .resize(self.joints.last().map_or(0, |j| j.index + 1), fallback);
            for joint in &self.joints {
                host.bones[joint.index] = joint
                    .node
                    .and_then(|node| scene.world_transform(node))
                    .map(Mat4::from)
                    .map_or(fallback, |m| m * basis * joint.inverse_pivot);
            }
            host.playing = scene
                .animation_mixers
                .get(self.root)
                .and_then(|m| {
                    menilla_assets::material_animation::playing_model_sequence(m, |action| {
                        if action.weight > 0. {
                            host.model
                                .clips
                                .iter()
                                .find(|clip| clip.name == action.clip().name)
                                .map(|clip| clip.sequence)
                        } else {
                            None
                        }
                    })
                });
        }
        // Zero source time still re-seats live transforms/billboards without advancing pools/events.
        if dt <= 0. {
            return Ok(());
        }
        let mut events = Vec::new();
        if let Some(mixer) = scene.animation_mixers.get(self.root) {
            for fired in mixer.events() {
                if let Some(event) = host
                    .model
                    .clips
                    .iter()
                    .find(|c| c.name == fired.clip_name)
                    .and_then(|c| c.events.get(fired.event_index))
                {
                    events.push(ModelEffectEvent {
                        root: self.root,
                        model: host.model.path.clone(),
                        event: event.clone(),
                        world_position: bone_frame(host, event.bone)
                            .transform_point3(Vec3::from(event.position)),
                    });
                }
            }
        }
        let seq = host.playing.map(|p| p.0).or(host.model.idle);
        let time = host.playing.map_or(host.age, |p| p.1);
        let mut budget = usize::MAX;
        let ride = host.ride.and_then(|transport| {
            scene
                .world_transform(transport)
                .map(|world| (transport, ride::yaw_frame(Mat4::from(world))))
        });
        for index in 0..host.model.emitters.len() {
            let emitter = &host.model.emitters[index];
            let transform = bone_frame(host, emitter.source.bone);
            let lod = (1. - (center.distance(eye) - 50.) * 0.02).clamp(0.25, 1.);
            let pool = &mut host.pools[index];
            recursive::prepare(pool, emitter, host.rng[index]);
            ride::retarget_pool(
                pool,
                if emitter.source.model_space() {
                    None
                } else {
                    ride
                },
            );
            let transform = if emitter.source.model_space() {
                transform
            } else {
                pool.ride.matrix().inverse() * transform
            };
            let (births, dropped) = simulate_pool(
                &emitter.source,
                pool,
                transform,
                seq,
                time,
                host.age,
                dt,
                true,
                &mut host.rng[index],
                &mut budget,
                &|point| ground(point + source_origin).map(|height| height - source_origin.y),
                density * lod,
            );
            host.births += births as u64;
            host.dropped += dropped as u64;
            let (births, dropped) = recursive::simulate(
                emitter,
                pool,
                transform,
                host.age,
                dt,
                true,
                &mut budget,
                density * lod,
            );
            host.births += births as u64;
            host.dropped += dropped as u64;
        }
        for index in 0..host.model.ribbons.len() {
            let ribbon = &host.model.ribbons[index];
            let transform = if host.kind == OwnerKind::Equipment {
                host.world * pose::basis()
            } else {
                bone_frame(host, ribbon.source.bone)
            };
            ride::retarget_trail(&mut host.trails[index], ride);
            let transform = host.trails[index].ride.matrix().inverse() * transform;
            let (animation, ribbon_time) = if host.kind == OwnerKind::Equipment {
                // equipment/spawn.rs: worn ribbons use RibbonSeq::Fixed(Stand), not ranged flex.
                (0, 0.)
            } else {
                (
                    seq.and_then(|s| host.model.clips.iter().find(|c| c.sequence == s))
                        .map_or(0, |c| c.anim_id),
                    time,
                )
            };
            simulate_trail(
                &ribbon.source,
                &mut host.trails[index],
                transform,
                animation,
                ribbon_time,
                dt,
                true,
            );
        }
        state.events.extend(events);
        Ok(())
    }
}

/// A same-frame native owner's render transform and actual animation palette.
/// `model` maps converted Myth model coordinates into the local render world;
/// `bones` map authored raw WoW coordinates into that world, with inverse pivot
/// already included. The consumer applies the axis basis only for a missing bone.
#[derive(Clone)]
pub struct NativeEmitterFrame {
    pub key: String,
    pub source: String,
    pub model: Mat4,
    pub bones: Vec<Option<Mat4>>,
    pub playing: Option<(usize, f32)>,
    pub equipment: bool,
    /// World props use their free scene clock; living owners use visual time.
    pub kind: OwnerKind,
    pub alpha: f32,
    pub visible: bool,
    pub committed: Option<[f32; 3]>,
}
