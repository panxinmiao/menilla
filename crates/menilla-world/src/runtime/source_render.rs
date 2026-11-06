//! World-owned source light publication and actual mesh-instance lifetimes.
//! Math stays in the pinned source ports. No package/prefab material is mutated:
//! the material adapter gives us both instance-owned alpha variants per batch.
use super::scene_state::{EnvironmentState, RenderSample, WorldLightSample};
use super::source_visibility::LiveWorlds;
use crate::runtime::wow_material_animation::{self, SourceLightingFrame, SourceLightingInputs};
use menilla_assets::{
    model_lighting::ModelLightHeader,
    source_entity_light::{
        AppliedLaw, EntityLightFrame, EntityLightState, FirstPart, GroundShade, ShadeResolve,
    },
    source_light_gpu::{SourceLightBindings, SourceLightPublication, SourceLightPublisher},
    source_wmo_portal::{CameraVerdict, PlacementId},
    source_world_lights::StaticM2LightInput,
    DecodedModel,
};
use myth::{math::Vec3A, prelude::*};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Weak},
};
mod carried;
mod effect_statics;
mod native_emitters;
pub use native_emitters::Bindings as NativeEmitterBindings;

const OPAQUE: u32 = 63;
const INTERIOR_FOG: u32 = 1 << 30;

/// The source `WmoGroupVis` predicate, independent of the prop's light owner.
#[derive(Default)]
struct FogMembership {
    owner: Option<PlacementId>,
    groups: Vec<u16>,
}
impl FogMembership {
    fn read(instance: &Value, model: &Value, group: Option<u16>) -> Self {
        let get = |key: &str| instance.get(key).or_else(|| model.get(key));
        if get("wmo_portal_instance").and_then(Value::as_bool) != Some(true)
            || get("wmo_group_visibility").and_then(Value::as_bool) != Some(true)
        {
            return Self::default();
        }
        Self {
            owner: get("wmo_placement_id")
                .and_then(Value::as_u64)
                .map(PlacementId),
            groups: group.map(|g| vec![g]).unwrap_or_else(|| {
                get("wmo_groups")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|g| g.as_u64().and_then(|g| u16::try_from(g).ok()))
                    .collect()
            }),
        }
    }
    fn sample(&self, camera: &CameraVerdict) -> Option<bool> {
        let id = self.owner.filter(|_| !self.groups.is_empty())?;
        Some(
            camera
                .placements
                .iter()
                .find(|p| p.id == id)
                .is_some_and(|p| {
                    self.groups
                        .iter()
                        .any(|&g| p.interior_fog.get(g as usize).copied().unwrap_or(false))
                }),
        )
    }
}

struct PartBinding {
    root: NodeHandle,
    materials: SourceLightingInputs,
    /// Source part order is the material adapter's authored batch order. A WMO
    /// display part has no InteriorLit; it must not become a matte first part.
    m2: Vec<bool>,
    fog: Vec<FogMembership>,
    carried: Option<carried::ModelLights>,
}
impl PartBinding {
    fn new(
        scene: &Scene,
        root: NodeHandle,
        model: &DecodedModel,
        instance: &Value,
    ) -> Option<Self> {
        let materials = wow_material_animation::source_lighting_inputs(scene, root)?;
        Some(Self {
            root,
            materials,
            carried: None,
            m2: model.meshes.iter().map(|m| m.wmo_batch.is_none()).collect(),
            fog: model
                .meshes
                .iter()
                .map(|m| FogMembership::read(instance, &model.metadata, m.wmo_group))
                .collect(),
        })
    }
    fn disable(&self) {
        self.materials.publish(disabled());
    }
    fn first_part(&self, scene: &Scene, center: Vec3) -> FirstPart {
        self.materials
            .batches()
            .find_map(|(batch, node)| {
                (scene.mesh(node).is_some() && self.m2.get(batch) == Some(&true))
                    .then_some(FirstPart::Bake { center })
            })
            .unwrap_or(FirstPart::None)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StaticKind {
    Wmo,
    Mddf,
    Modd,
}
struct StaticGroundShadow {
    source: Weak<menilla_assets::environment_data::RegionEnvironment>,
    position: [u32; 3],
    shadowed: bool,
}
struct StaticBinding {
    part: PartBinding,
    kind: StaticKind,
    source_key: Option<String>,
    /// Actual generational root lifetime, distinct from the source occurrence.
    holder_key: String,
    probe_ready: bool,
    probe_slot: Option<u16>,
    interior_source: bool,
    ground_shadow: Option<StaticGroundShadow>,
    error: Option<String>,
}
struct EntityBinding {
    root: NodeHandle,
    body_alpha: f32,
    body: super::source_body_visibility::BodyVisibility,
    center: Option<Vec3>,
    containment: bool,
    audio_bounds: Option<menilla_assets::source_wmo_portal::Aabb>,
    audio_claim: Option<menilla_assets::source_wmo_portal::body::UnitRoomClaim>,
    audio_frame: Option<(
        u64,
        Affine3A,
        menilla_assets::source_wmo_portal::AudioEnvironmentFrame,
    )>,
    parts: Vec<PartBinding>,
    state: EntityLightState,
    shade: GroundShade,
    emitters: native_emitters::Bindings,
    error: Option<String>,
}

pub struct SourceRenderer {
    publisher: SourceLightPublisher,
    effect_statics: effect_statics::EffectStatics,
    statics: HashMap<NodeHandle, StaticBinding>,
    static_emitters: HashMap<NodeHandle, native_emitters::Bindings>,
    entities: HashMap<NodeHandle, EntityBinding>,
    last: Option<SourceLightPublication>,
    effect_frame: Option<crate::effects::SourceEffectFrame>,
    unavailable: Option<String>,
    missing_sources: usize,
    frames: u64,
}
impl SourceRenderer {
    pub fn new() -> Self {
        Self {
            publisher: SourceLightPublisher::new(),
            effect_statics: Default::default(),
            statics: HashMap::new(),
            static_emitters: HashMap::new(),
            entities: HashMap::new(),
            last: None,
            effect_frame: None,
            unavailable: None,
            missing_sources: 0,
            frames: 0,
        }
    }
    pub fn bindings(&self) -> Arc<SourceLightBindings> {
        self.publisher.bindings()
    }

    pub fn register_effect_statics(&mut self, region: &Value) {
        self.effect_statics.register(&mut self.publisher, region);
    }

    pub fn contains_entity(&self, root: NodeHandle) -> bool {
        self.entities.contains_key(&root)
    }

    pub fn is_published(&self) -> bool {
        self.last.is_some()
    }

    /// Call after installing the instance material behavior. A MODS occurrence
    /// has its own holder; equal SH values may share a refcounted source slot.
    pub fn register_static(
        &mut self,
        scene: &Scene,
        root: NodeHandle,
        model: &DecodedModel,
        instance: &Value,
    ) {
        self.release(root);
        // Geometry-free source effects still own a placed emitter lifetime.
        self.static_emitters.insert(
            root,
            native_emitters::Bindings::attach_doodad(scene, root, model),
        );
        let Some(part) = PartBinding::new(scene, root, model, instance) else {
            return;
        };
        let is_wmo = model.meshes.iter().all(|m| m.wmo_batch.is_some());
        let kind = if is_wmo {
            StaticKind::Wmo
        } else if instance["kind"].as_str() == Some("wmo_doodad") {
            StaticKind::Modd
        } else {
            StaticKind::Mddf
        };
        let error = if is_wmo {
            None
        } else {
            StaticM2LightInput::from_metadata(&model.metadata)
                .err()
                .map(|e| e.to_string())
        };
        self.statics.insert(
            root,
            StaticBinding {
                part,
                kind,
                source_key: instance["source_placement_key"].as_str().map(str::to_owned),
                holder_key: format!("static:{root:?}"),
                probe_ready: false,
                probe_slot: None,
                interior_source: false,
                ground_shadow: None,
                error,
            },
        );
    }

    /// Every M2 entity batch builds a bake variant in source display.rs, even
    /// unlit/billboard batches. The source header vertex-box centre is used,
    /// never posed idle bounds, collision hull, or the first mesh's centre.
    pub fn register_entity(
        &mut self,
        scene: &Scene,
        root: NodeHandle,
        model: &DecodedModel,
        containment: bool,
    ) {
        let result = body_center(&model.metadata);
        let error = result.as_ref().err().cloned();
        let mut parts: Vec<_> = PartBinding::new(scene, root, model, &Value::Null)
            .into_iter()
            .collect();
        for part in &mut parts {
            part.carried = Some(carried::ModelLights::attach(scene, root, model, false));
        }
        if let Some(entity) = self.entities.get_mut(&root) {
            // Source insert_if_new keeps the light node's ramp across a visual
            // rebuild of the same root. A new generational root gets new state.
            entity.center = result.ok();
            entity.error = error;
            entity.parts = parts;
            entity.body = super::source_body_visibility::BodyVisibility::attach(scene, root, model);
            entity.emitters = native_emitters::Bindings::attach(scene, root, model, false);
            entity.containment = containment;
            entity.audio_bounds = super::source_body_visibility::source_bound(&model.metadata).ok();
            entity.audio_claim = None;
            entity.audio_frame = None;
            entity.state.on_bake_part_added();
            return;
        }
        self.release(root);
        self.entities.insert(
            root,
            EntityBinding {
                root,
                body_alpha: 1.,
                body: super::source_body_visibility::BodyVisibility::attach(scene, root, model),
                center: result.ok(),
                containment,
                audio_bounds: super::source_body_visibility::source_bound(&model.metadata).ok(),
                audio_claim: None,
                audio_frame: None,
                parts,
                state: EntityLightState::default(),
                shade: GroundShade::default(),
                emitters: native_emitters::Bindings::attach(scene, root, model, false),
                error,
            },
        );
    }

    /// Held/worn models borrow the body's root law and slot; they never acquire
    /// another seat or use their own vertex box for the wearer's collector.
    pub fn register_entity_part(
        &mut self,
        scene: &Scene,
        anchor: NodeHandle,
        root: NodeHandle,
        model: &DecodedModel,
    ) {
        menilla_assets::source_order_metadata::set_parent_key(scene, root, anchor);
        let Some(entity) = self.entities.get_mut(&anchor) else {
            return;
        };
        entity.parts.retain(|p| p.root != root);
        entity.emitters.remove_root(root);
        entity
            .emitters
            .append(native_emitters::Bindings::attach(scene, root, model, true));
        if let Some(mut part) = PartBinding::new(scene, root, model, &Value::Null) {
            part.carried = Some(carried::ModelLights::attach(scene, root, model, true));
            entity.parts.push(part);
            entity.state.on_bake_part_added();
        }
        entity.body.register_part(scene, root);
    }

    /// Safe for an already despawned root. Release the entity seat before any
    /// table reset, and release a prop holder without releasing another copy.
    pub fn release(&mut self, root: NodeHandle) {
        self.static_emitters.remove(&root);
        if let Some(binding) = self.statics.remove(&root) {
            self.publisher.remove_probe(&binding.holder_key);
        }
        if let Some(mut binding) = self.entities.remove(&root) {
            self.publisher.with_probes(|p| binding.state.release(p));
        }
        for binding in self.entities.values_mut() {
            binding.parts.retain(|p| p.root != root);
            binding.emitters.remove_root(root);
        }
    }

    pub fn sync(&mut self, scene: &Scene, environment: &EnvironmentState, dt: f32) {
        let departed: Vec<_> = self
            .statics
            .keys()
            .chain(self.static_emitters.keys())
            .chain(self.entities.keys())
            .copied()
            .filter(|&root| scene.node(root).is_none())
            .collect();
        for root in departed {
            self.release(root);
        }
        for entity in self.entities.values_mut() {
            entity.parts.retain(|p| scene.node(p.root).is_some());
        }
        let Some((sample, lights)) = environment
            .render_sample()
            .zip(environment.world_light_inputs())
        else {
            self.disable("same-frame source camera/lighting unavailable");
            return;
        };
        self.missing_sources = lights.incomplete_sources;
        let mut worlds = LiveWorlds::new(scene);
        for binding in self.statics.values_mut() {
            sync_static(&mut self.publisher, binding, &mut worlds, &sample, &lights);
        }
        for binding in self.entities.values_mut() {
            sync_entity(
                &mut self.publisher,
                binding,
                scene,
                &mut worlds,
                &sample,
                dt,
            );
        }
        // Extraction runs after all holders/owned seats have changed this frame.
        self.publish(scene, &sample, &lights);
    }

    /// Whole-object unit election follows the same-frame camera/portal verdict.
    /// The host retains structural-root/form visibility; only mesh leaves and
    /// source material visibility inputs belong to this source culling pass.
    pub fn sync_body_visibility(&mut self, scene: &mut Scene, source: &EnvironmentState) {
        let sample = source.body_sample();
        let frame = sample.map(|(environment, camera, clip, _)| {
            menilla_assets::source_wmo_portal::body::BodyVisibilityFrame::new(
                environment,
                camera,
                Some(clip),
            )
        });
        let context = sample
            .zip(frame.as_ref())
            .map(|((environment, _, _, origin), frame)| (environment, frame, origin));
        for entity in self.entities.values_mut() {
            let host_visible = scene.node(entity.root).is_some_and(|node| node.visible);
            entity.body.sync(scene, context, 1, host_visible);
        }
    }

    /// Called after the source palette writers. Refreshes carried-light world
    /// positions and item anchors without advancing classification/ramp clocks.
    pub fn refresh_after_animation(&mut self, scene: &Scene, environment: &EnvironmentState) {
        if self.last.is_none() {
            return;
        }
        let Some((sample, lights)) = environment
            .render_sample()
            .zip(environment.world_light_inputs())
        else {
            self.disable("same-frame source camera/lighting unavailable");
            return;
        };
        for entity in self.entities.values() {
            publish_entity_parts(entity, scene, sample.origin);
        }
        self.publish(scene, &sample, &lights);
    }

    pub fn native_emitter_frames(&self, scene: &Scene) -> Vec<crate::effects::NativeEmitterFrame> {
        let mut out = Vec::new();
        let sequences = wow_material_animation::HostSequences::new(scene);
        for binding in self.static_emitters.values() {
            binding.frames(scene, &sequences, None, &mut out);
        }
        for binding in self.entities.values() {
            let start = out.len();
            binding.emitters.frames(
                scene,
                &sequences,
                binding.state.output().and_then(|v| v.particle_light),
                &mut out,
            );
            for frame in &mut out[start..] {
                frame.alpha *= binding.body_alpha;
            }
        }
        out
    }

    /// Unit audio consumes the actual installed root and the canonical cached
    /// body-room query; it never substitutes the camera or a projected Game floor.
    pub fn audio_environment(
        &mut self,
        scene: &Scene,
        source: &EnvironmentState,
        root: NodeHandle,
    ) -> Option<menilla_assets::source_wmo_portal::AudioEnvironmentFrame> {
        let (environment, origin) = source.prepared_environment()?;
        let binding = self.entities.get_mut(&root)?;
        let world = absolute_world(scene, root, origin)?;
        let Some(bounds) = binding.audio_bounds.as_ref() else {
            binding.error = Some("source body audio: authored body bound unavailable".into());
            binding.audio_claim = None;
            binding.audio_frame = None;
            return None;
        };
        let serial = source.frame_serial();
        if let Some((sampled, previous, frame)) = binding.audio_frame {
            if sampled == serial && previous == world {
                return Some(frame);
            }
        }
        let sample = (|| -> anyhow::Result<_> {
            let claim = environment.sample_body_room(
                &world,
                Some(bounds),
                binding.audio_claim.as_ref(),
                1,
            )?;
            let frame =
                environment.sample_audio_environment(Vec3::from(world.translation), Some(claim))?;
            Ok((claim, frame))
        })();
        match sample {
            Ok((claim, frame)) => {
                binding.audio_claim = Some(claim);
                binding.audio_frame = Some((serial, world, frame));
                Some(frame)
            }
            Err(error) => {
                binding.error = Some(format!("source body audio: {error:#}"));
                binding.audio_claim = None;
                binding.audio_frame = None;
                None
            }
        }
    }

    /// Share the actual body's cached source room claim with the movement-camera
    /// water corridor. Camera-eye water never substitutes for unit ownership.
    pub fn body_liquid(
        &mut self,
        scene: &Scene,
        source: &EnvironmentState,
        root: NodeHandle,
    ) -> Option<menilla_assets::source_liquid::LiquidHit> {
        let frame = self.audio_environment(scene, source, root)?;
        let claim = self.entities.get(&root)?.audio_claim?;
        let (environment, _) = source.prepared_environment()?;
        match environment
            .sample_body_liquid(Vec3::from_array(frame.feet_absolute_render), Some(claim))
        {
            Ok(liquid) => liquid,
            Err(error) => {
                self.entities.get_mut(&root)?.error =
                    Some(format!("source body liquid: {error:#}"));
                None
            }
        }
    }

    pub fn body_room_reach(&self, scene: &Scene, root: NodeHandle) -> Option<f32> {
        self.entities.get(&root)?.body.room_probe_reach(scene)
    }

    pub fn particle_light(&self, root: NodeHandle) -> Option<[f32; 3]> {
        self.last?;
        self.entities.get(&root)?.state.output()?.particle_light
    }

    pub fn node_ambient(&self, root: NodeHandle) -> Option<[f32; 3]> {
        self.last?;
        self.entities.get(&root)?.state.output()?.node_ambient
    }

    pub fn body_visible(&self, scene: &Scene, root: NodeHandle) -> bool {
        scene.node(root).is_some_and(|node| node.visible)
            && self
                .entities
                .get(&root)
                .is_none_or(|binding| binding.body.elected() != Some(false))
    }

    /// RenderAlpha belongs to the model owner, independently of authored
    /// MatAnim alpha, particle tracks and the existing room/visibility gates.
    pub fn set_body_alpha(&mut self, root: NodeHandle, alpha: f32) {
        if let Some(binding) = self.entities.get_mut(&root) {
            binding.body_alpha = alpha;
        }
    }

    pub fn effect_frame(&self) -> Option<crate::effects::SourceEffectFrame> {
        self.effect_frame.clone()
    }

    fn publish(&mut self, scene: &Scene, sample: &RenderSample<'_>, lights: &WorldLightSample<'_>) {
        let mut points = lights.point_lights.to_vec();
        for entity in self.entities.values() {
            if scene.node(entity.root).is_none() {
                continue;
            }
            for part in &entity.parts {
                if let Some(carried) = &part.carried {
                    carried.sample(scene, sample.origin, &mut points);
                }
            }
        }
        let effect_materials = self
            .effect_statics
            .sample(&mut self.publisher, sample, lights);
        let mut header = ModelLightHeader::pack(sample.light, true);
        let packed = menilla_assets::model_lighting::pack_point_lights(
            &mut header,
            sample.eye_absolute,
            &points,
        );
        match self
            .publisher
            .publish_frame(&header, sample.eye_absolute, &points)
        {
            Ok(report) => {
                self.effect_frame = Some(
                    crate::effects::SourceEffectFrame::new(header, packed, sample.origin)
                        .with_statics(effect_materials),
                );
                self.last = Some(report);
                self.frames += 1;
                self.unavailable = None;
            }
            Err(error) => self.disable(&error.to_string()),
        }
    }

    fn disable(&mut self, reason: &str) {
        for s in self.statics.values() {
            s.part.disable();
        }
        for e in self.entities.values() {
            for p in &e.parts {
                p.disable();
            }
        }
        self.last = None;
        self.effect_frame = None;
        self.unavailable = Some(reason.to_owned());
    }

    pub fn diagnostics(&self) -> Value {
        json!({"status":if self.last.is_some(){"published"}else{"unavailable"},"frames":self.frames,
            "static_instances":self.statics.len(),"entity_roots":self.entities.len(),
            "point_lights":self.last.map(|p|p.point_count),"live_probe_slots":self.last.map(|p|p.live_probe_slots),
            "probe_generation":self.last.map(|p|p.probe_generation),"missing_recipe_sources":self.missing_sources,
            "unavailable":self.unavailable,
            "effect_static_errors":self.effect_statics.errors,
            "instance_errors":self.statics.values().filter_map(|b|b.error.as_ref()).chain(self.entities.values().filter_map(|b|b.error.as_ref())).collect::<Vec<_>>(),
            "native_emitter_errors":self.entities.values().flat_map(|e|&e.emitters.errors)
                .chain(self.static_emitters.values().flat_map(|e| &e.errors)).collect::<Vec<_>>(),
            "carried_light_errors":self.entities.values().flat_map(|e|&e.parts).filter_map(|p|p.carried.as_ref()).flat_map(|c|&c.errors).collect::<Vec<_>>(),
            "body_visibility":self.entities.values().map(|e|e.body.diagnostics()).collect::<Vec<_>>(),
            "native_emitter_consumer":"same-frame body/equipment/doodad palette snapshots consumed by NativeEffectsRuntime"})
    }
}
impl Drop for SourceRenderer {
    fn drop(&mut self) {
        for entity in self.entities.values_mut() {
            self.publisher.with_probes(|p| entity.state.release(p));
        }
        self.publisher.clear_probes();
    }
}

fn disabled() -> SourceLightingFrame {
    SourceLightingFrame {
        enabled: false,
        origin: Vec3::ZERO,
        anchor: None,
        tag: 0,
        shade_family: None,
        interior_prop: None,
    }
}

fn body_center(metadata: &Value) -> Result<Vec3, String> {
    let input = StaticM2LightInput::from_metadata(metadata).map_err(|e| e.to_string())?;
    Ok(input.bounds.map_or(Vec3::ZERO, |b| {
        let p = (Vec3::from_array(b.bbox_min) + Vec3::from_array(b.bbox_max)) * 0.5;
        Vec3::new(-p.y, p.z, -p.x)
    }))
}

fn absolute_world(scene: &Scene, root: NodeHandle, origin: Vec3) -> Option<Affine3A> {
    let mut world = super::source_visibility::live_world(scene, root)?;
    world.translation += Vec3A::from(origin);
    Some(world)
}

fn cached_absolute_world(
    worlds: &mut LiveWorlds<'_>,
    root: NodeHandle,
    origin: Vec3,
) -> Option<Affine3A> {
    let mut world = worlds.world(root)?;
    world.translation += Vec3A::from(origin);
    Some(world)
}

fn sync_static(
    publisher: &mut SourceLightPublisher,
    binding: &mut StaticBinding,
    worlds: &mut LiveWorlds<'_>,
    sample: &RenderSample<'_>,
    lights: &WorldLightSample<'_>,
) {
    if binding.error.is_some() {
        binding.part.disable();
        return;
    }
    let Some(world) = cached_absolute_world(worlds, binding.part.root, sample.origin) else {
        binding.part.disable();
        return;
    };
    let pos = Vec3::from(world.translation);
    if binding.kind == StaticKind::Modd && !binding.probe_ready {
        let Some(key) = binding
            .source_key
            .as_ref()
            .filter(|k| lights.successful_modd_keys.contains(*k))
        else {
            binding.error = Some("MODD source light classification missing".into());
            binding.part.disable();
            return;
        };
        if let Some(probe) = lights
            .prop_probes
            .iter()
            .find(|p| p.source_placement_key == *key)
        {
            binding.interior_source = true;
            binding.probe_slot = publisher.replace_static_probe(&binding.holder_key, probe.probe);
        }
        binding.probe_ready = true;
    }
    let interior = binding.probe_slot.is_some();
    let family = if binding.kind == StaticKind::Wmo || binding.interior_source {
        0.6
    } else {
        let position = pos.to_array().map(f32::to_bits);
        let shadowed = match binding.ground_shadow.as_ref() {
            Some(cached)
                if cached.position == position
                    && std::ptr::eq(cached.source.as_ptr(), sample.environment.source()) =>
            {
                cached.shadowed
            }
            _ => match sample.environment.sample_ground_shadow(pos) {
                Ok(shadowed) => {
                    binding.ground_shadow = Some(StaticGroundShadow {
                        source: sample.environment.source_identity(),
                        position,
                        shadowed,
                    });
                    shadowed
                }
                Err(error) => {
                    binding.error = Some(error.to_string());
                    binding.part.disable();
                    return;
                }
            },
        };
        if shadowed {
            0.2
        } else {
            0.6
        }
    };
    let base = OPAQUE | binding.probe_slot.map_or(0, |s| u32::from(s) << 6);
    binding.part.materials.publish_each(|batch, _| {
        // An unreferenced interior MODD retains probe_bits' initial fog flag;
        // referenced content gets the camera's exact same-frame group flood.
        let fog = binding
            .part
            .fog
            .get(batch)
            .and_then(|f| f.sample(sample.camera))
            .unwrap_or(interior);
        SourceLightingFrame {
            enabled: true,
            origin: sample.origin,
            anchor: None,
            tag: base | if fog { INTERIOR_FOG } else { 0 },
            shade_family: Some(family),
            interior_prop: (binding.part.m2.get(batch) == Some(&true)).then_some(interior),
        }
    });
}

fn sync_entity(
    publisher: &mut SourceLightPublisher,
    binding: &mut EntityBinding,
    scene: &Scene,
    worlds: &mut LiveWorlds<'_>,
    sample: &RenderSample<'_>,
    dt: f32,
) {
    let Some(center) = binding.center else {
        for p in &binding.parts {
            p.disable();
        }
        return;
    };
    let Some(world) = cached_absolute_world(worlds, binding.root, sample.origin) else {
        for p in &binding.parts {
            p.disable();
        }
        return;
    };
    let first = binding
        .parts
        .iter()
        .map(|p| p.first_part(scene, center))
        .find(|p| !matches!(p, FirstPart::None))
        .unwrap_or(FirstPart::None);
    let frame = EntityLightFrame {
        world_from_local: world,
        containment: binding.containment,
        body_center: Some(center),
        first_part: first,
        has_lit_emitters: binding.emitters.has_lit_emitters(scene),
        residency_generation: 1,
        scene_ambient: sample.light.ambient,
        camera: sample.camera,
    };
    let result = publisher.with_probes(|probes| {
        binding
            .state
            .classify(sample.environment, &frame, probes, Some(&mut binding.shade))
    });
    let _output = match result {
        Ok(Some(output)) => output,
        Ok(None) => {
            for p in &binding.parts {
                p.disable();
            }
            return;
        }
        Err(error) => {
            binding.error = Some(error.to_string());
            for p in &binding.parts {
                p.disable();
            }
            return;
        }
    };
    let pos = Vec3::from(world.translation);
    binding.shade.advance(pos, dt, || {
        match sample.environment.sample_ground_shadow(pos) {
            Ok(shadowed) => ShadeResolve::Ready(shadowed),
            Err(_) => ShadeResolve::Pending,
        }
    });
    publish_entity_parts(binding, scene, sample.origin);
    binding.error = None;
}

fn publish_entity_parts(binding: &EntityBinding, scene: &Scene, origin: Vec3) {
    let Some(output) = binding.state.output() else {
        return;
    };
    let byte = binding.shade.byte();
    let (payload, family, interior) = match output.law {
        AppliedLaw::Exterior => (u32::from(byte) << 6, 1.0, false),
        AppliedLaw::Matte => (u32::from(byte) << 6, 0.6, false),
        AppliedLaw::Bake(slot) => (u32::from(slot) << 6, 0.6, true),
    };
    let tag = OPAQUE | payload | if output.interior_fog { INTERIOR_FOG } else { 0 };
    for part in &binding.parts {
        part.materials.publish_each(|batch, _| {
            if part.m2.get(batch) != Some(&true) {
                return disabled();
            }
            SourceLightingFrame {
                enabled: true,
                origin,
                anchor: part
                    .carried
                    .as_ref()
                    .and_then(|c| c.anchor(scene, batch, origin)),
                tag,
                shade_family: Some(family),
                interior_prop: Some(interior),
            }
        });
    }
}

#[cfg(test)]
mod tests;
