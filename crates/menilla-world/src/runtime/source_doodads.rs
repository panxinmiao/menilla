//! Pinned placed-M2 hosts: one source arm, one actual action clock, one rig pose.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use anyhow::{ensure, Context, Result};
use benilla_formats::doodad_animation::{sound_event, DoodadAnimation, DoodadTier};
use menilla_assets::source_creature_animation::AnimRng;
use myth::{
    animation::{AnimationAction, AnimationClip, LoopMode, PlaybackPolicy},
    prelude::*,
    resources::Input,
    scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
mod gate;
pub(crate) use gate::{doodad_fade_alpha, doodad_fade_band};
pub use gate::{GateSource, GateVerdict};

#[derive(Clone, Debug)]
pub struct SoundEvent {
    pub owner: u64,
    pub key: String,
    pub ident: [u8; 4],
    pub kit: u32,
    pub position: [f32; 3],
}
#[derive(Clone)]
pub struct Frame {
    pub key: String,
    /// Host clock exists only for FirstSeq. Clock-only sound arms do not move FX
    /// onto EmitClock::Host; global-only FX remain on their source global clock.
    pub sequence: Option<(usize, f32)>,
    pub palette: Option<Vec<Mat4>>,
    pub global_time: f64,
    pub drawn: bool,
    pub alpha: f32,
}
pub struct Gate<'a> {
    pub key: &'a str,
    pub drawn: bool,
}

struct Clock {
    clip: Option<usize>,
    armed_at: f32,
    window_hi: f32,
    anim_id: Option<u16>,
    active: bool,
    track: Option<(usize, f32, bool)>,
    action: Option<AnimationAction>,
}
/// The worker's canonical raw curves are shared by every source occurrence.
/// The small legacy JSON contract is accepted only at the older API boundary.
struct Source {
    rig: Arc<menilla_assets::PreparedRig>,
    idle_id: u16,
}
impl std::ops::Deref for Source {
    type Target = menilla_assets::PreparedRig;
    fn deref(&self) -> &Self::Target {
        &self.rig
    }
}
impl Source {
    fn idle_clip(&self) -> Option<&benilla_formats::ModelAnimation> {
        self.animations
            .iter()
            .find(|c| c.anim_id == self.idle_id)
            .or_else(|| self.animations.first())
            .map(AsRef::as_ref)
    }
    fn tier(&self) -> DoodadTier {
        if self.skeleton.bones.is_empty() {
            DoodadTier::Static
        } else if self.idle_clip().is_some_and(|c| !c.is_rest_pose()) {
            DoodadTier::FirstSeq
        } else if !self.globals.is_empty() {
            DoodadTier::GlobalSeqOnly
        } else {
            DoodadTier::Static
        }
    }
    fn arms_for_sound(&self) -> bool {
        self.idle_clip().is_some_and(|idle| {
            self.animations
                .iter()
                .filter(|c| c.anim_id == idle.anim_id)
                .any(|c| c.events.iter().any(|e| sound_event(e.ident)))
        })
    }
    fn needs_host(&self) -> bool {
        self.tier() != DoodadTier::Static || self.arms_for_sound()
    }
    fn pick_variation(&self, id: u16, roll: u16) -> Option<&benilla_formats::ModelAnimation> {
        let mut roll = i32::from(roll);
        let mut head = None;
        for clip in self.animations.iter().filter(|c| c.anim_id == id) {
            head.get_or_insert(clip.as_ref());
            if roll < i32::from(clip.frequency) {
                return Some(clip);
            }
            roll -= i32::from(clip.frequency);
        }
        head
    }
}
impl Clock {
    fn new(source: &Source) -> Self {
        let arm = (source.tier() == DoodadTier::FirstSeq || source.arms_for_sound())
            .then(|| source.idle_clip())
            .flatten();
        Self {
            clip: arm.map(|c| c.seq_index),
            armed_at: 0.,
            window_hi: f32::NEG_INFINITY,
            anim_id: arm.map(|c| c.anim_id),
            active: false,
            track: None,
            action: None,
        }
    }
    fn arm_clock(&self, source: &Source, now: f32) -> Option<(usize, f32)> {
        let seq = self.clip?;
        let clip = source.animations.iter().find(|c| c.seq_index == seq)?;
        Some((
            seq,
            if clip.duration > 0. {
                (now - self.armed_at).rem_euclid(clip.duration)
            } else {
                0.
            },
        ))
    }
    /// Update scans last frame's active arm, before PostUpdate reroll/gate.
    fn events(&mut self, source: &Source, now: f32) -> Vec<benilla_formats::AnimEvent> {
        if !self.active {
            self.track = None;
            return vec![];
        }
        let Some((seq, cur)) = self.arm_clock(source, now) else {
            return vec![];
        };
        let previous = self.track.filter(|t| t.0 == seq);
        self.track = Some((seq, cur, previous.is_none()));
        let Some((_, last, armed)) = previous else {
            return vec![];
        };
        let prev = if armed && last <= 0.25 { -1. } else { last };
        let clip = source
            .animations
            .iter()
            .find(|c| c.seq_index == seq)
            .unwrap();
        if cur == prev {
            return vec![];
        }
        let mut out = vec![];
        let mut scan = |lo, hi| {
            out.extend(
                clip.events
                    .iter()
                    .filter(|e| e.time > lo && e.time <= hi && sound_event(e.ident))
                    .copied(),
            )
        };
        if cur >= prev {
            scan(prev, cur);
        } else {
            scan(prev, clip.duration + 1.);
            scan(-1., cur);
        }
        out
    }
    fn prepare(&mut self, source: &Source, now: f32, dt: f32, drawn: bool, rng: &mut AnimRng) {
        let mut rearmed = false;
        if let Some(id) = self.anim_id {
            if now >= self.window_hi {
                if let Some(clip) = source.pick_variation(id, rng.draw()) {
                    let replay = rng.replay_count((clip.min_replay, clip.max_replay));
                    self.armed_at = now;
                    self.window_hi = now + (clip.duration * replay as f32).max(f32::EPSILON);
                    self.clip = Some(clip.seq_index);
                    rearmed = true;
                } else {
                    self.anim_id = None;
                }
            }
        }
        if source.tier() == DoodadTier::FirstSeq {
            if !drawn {
                self.action = None;
            } else if rearmed || !self.active {
                let clip = source
                    .animations
                    .iter()
                    .find(|c| Some(c.seq_index) == self.clip)
                    .unwrap();
                let mut action = AnimationAction::new(Arc::new(AnimationClip {
                    name: format!("source_doodad_{}", clip.seq_index),
                    duration: clip.duration,
                    tracks: vec![],
                    events: vec![],
                }));
                action.loop_mode = LoopMode::Loop;
                action.set_playback_policy(PlaybackPolicy::FrameCrossings);
                action.enabled = true;
                // gate's resume runs after reroll. The real action then advances
                // by this frame's dt, exactly as AnimationSystems does upstream.
                action.time = self.arm_clock(source, now).unwrap().1;
                self.action = Some(action);
            }
            if let Some(action) = &mut self.action {
                action.update(dt);
            }
        }
        self.active = drawn;
    }
    fn sequence(&self) -> Option<(usize, f32)> {
        Some((self.clip?, self.action.as_ref()?.time))
    }
}

struct State {
    clock: Clock,
    pose: super::pose::EquipmentPose,
    models: Vec<Mat4>,
    global_anchor: Option<f64>,
    global_time: f64,
    error: Option<String>,
}
struct Host {
    owner: u64,
    source: Arc<Source>,
    state: Arc<Mutex<State>>,
    joints: Vec<NodeHandle>,
    world: Affine3A,
}
struct Reader(Arc<Mutex<State>>);
impl SceneLogic for Reader {
    fn update(&mut self, _: &mut Scene, _: &Input, _: f32) {}
}

#[derive(Default)]
pub struct Doodads {
    sources: BTreeMap<String, Arc<Source>>,
    hosts: BTreeMap<String, Host>,
    order: Vec<String>,
    next_owner: u64,
    events: Vec<SoundEvent>,
}
impl Doodads {
    pub fn remove(&mut self, key: &str) {
        self.hosts.remove(key);
        self.order.retain(|recorded| recorded != key);
    }
    /// Call before LiveMaterials::install. `world` is the actual local-region
    /// placement, not a preview or another copy of the WMO parent transform.
    pub fn attach(
        &mut self,
        scene: &mut Scene,
        root: Option<NodeHandle>,
        key: &str,
        metadata: &Value,
        world: Affine3A,
    ) -> Result<bool> {
        let raw = &metadata["source_doodad_animation"];
        if raw.is_null() {
            return Ok(false);
        }
        if self.hosts.contains_key(key) {
            return Ok(true);
        }
        let source: DoodadAnimation = serde_json::from_value(raw.clone())?;
        ensure!(source.version == 1, "unsupported placed animation contract");
        let idle_id = source.playable_lookup.first().map_or(0, |p| p.resolved_id);
        let source = Arc::new(Source {
            idle_id,
            rig: Arc::new(menilla_assets::PreparedRig {
                skeleton: source.skeleton,
                globals: source.globals,
                animations: Arc::new(source.clips.into_iter().map(Arc::new).collect()),
                names: BTreeMap::new(),
            }),
        });
        self.attach_source(scene, root, key, source, world)
    }
    /// Same source arm/reroll/gate/pose as `attach`, without serialized curves
    /// or a second animation bank on each placed occurrence.
    pub fn attach_prepared(
        &mut self,
        scene: &mut Scene,
        root: NodeHandle,
        key: &str,
        model: &menilla_assets::DecodedModel,
        world: Affine3A,
    ) -> Result<bool> {
        let Some(rig) = model.source_rig.as_ref() else {
            return Ok(false);
        };
        let path = model.metadata["source_m2"]
            .as_str()
            .or_else(|| model.metadata["source"].as_str())
            .context("placed source missing")?;
        let idle_id = model.metadata["menilla_idle_animation"]
            .as_u64()
            .unwrap_or(0) as u16;
        let source = self
            .sources
            .entry(format!("{}:{idle_id}", path.to_ascii_lowercase()))
            .or_insert_with(|| {
                Arc::new(Source {
                    rig: rig.clone(),
                    idle_id,
                })
            })
            .clone();
        self.attach_source(scene, Some(root), key, source, world)
    }
    fn attach_source(
        &mut self,
        scene: &mut Scene,
        root: Option<NodeHandle>,
        key: &str,
        source: Arc<Source>,
        world: Affine3A,
    ) -> Result<bool> {
        if self.hosts.contains_key(key) {
            return Ok(true);
        }
        if !source.needs_host() {
            return Ok(false);
        }
        let mut names = HashMap::new();
        if let Some(root) = root {
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                if let Some(v) = scene.node(n) {
                    stack.extend_from_slice(v.children());
                }
                if let Some(name) = scene.name(n) {
                    names.insert(name.to_owned(), n);
                }
            }
        }
        let joints = if root.is_some() && source.tier() != DoodadTier::Static {
            (0..source.skeleton.bones.len())
                .map(|i| {
                    names
                        .get(&format!("m2_bone_{i}"))
                        .copied()
                        .context("animated placed model lost original skeleton")
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![]
        };
        let state = Arc::new(Mutex::new(State {
            clock: Clock::new(&source),
            pose: Default::default(),
            models: vec![],
            global_anchor: None,
            global_time: 0.,
            error: None,
        }));
        if let Some(root) = root {
            let mut info = BehaviorMetadata::new(format!("source-doodad-{root:?}"));
            info.owner = BehaviorOwner::Node(root);
            info.phase = BehaviorPhase::AfterAnimation;
            scene.add_behavior(info, Reader(state.clone()))?;
        }
        self.next_owner += 1;
        self.order.push(key.to_owned());
        self.hosts.insert(
            key.into(),
            Host {
                owner: self.next_owner,
                source,
                state,
                joints,
                world,
            },
        );
        Ok(true)
    }
    /// The World calls this once with its already-computed source gates and its
    /// shared animation RNG. Missing gate is explicit non-admission, not outdoors.
    pub fn update(
        &mut self,
        scene: &mut Scene,
        now: f64,
        dt: f32,
        camera: Affine3A,
        rng: &mut AnimRng,
        gates: &[Gate<'_>],
    ) -> Result<()> {
        let gates = gates
            .iter()
            .map(|g| (g.key, g.drawn))
            .collect::<HashMap<_, _>>();
        for key in &self.order {
            let host = self.hosts.get_mut(key).expect("recorded placement");
            let mut state = host.state.lock().expect("doodad pose poisoned");
            for marker in state.clock.events(&host.source, now as f32) {
                // Source EventFrame returns None without a rig; the routing
                // callback falls back to placement origin, not raw event offset.
                let point = if host.source.tier() != DoodadTier::Static {
                    state
                        .models
                        .get(marker.bone as usize)
                        .zip(host.source.skeleton.bones.get(marker.bone as usize))
                        .map(|(matrix, bone)| {
                            (*matrix * Mat4::from_translation(-Vec3::from(bone.pivot)))
                                .transform_point3(Vec3::from(marker.position))
                        })
                        .map(|p| host.world.transform_point3(Vec3::new(-p.y, p.z, -p.x)))
                        .unwrap_or(host.world.translation.into())
                } else {
                    host.world.translation.into()
                };
                self.events.push(SoundEvent {
                    owner: host.owner,
                    key: key.clone(),
                    ident: marker.ident,
                    kit: marker.data,
                    position: point.to_array(),
                });
            }
            state.clock.prepare(
                &host.source,
                now as f32,
                dt,
                gates.get(key.as_str()).copied().unwrap_or(false),
                rng,
            );
            state.global_time = now - *state.global_anchor.get_or_insert(now);
            if !state.clock.active || host.source.tier() == DoodadTier::Static {
                continue;
            }
            let seq = state.clock.sequence();
            let clip =
                seq.and_then(|(seq, _)| host.source.animations.iter().find(|c| c.seq_index == seq));
            let global_time = state.global_time;
            let models = state.pose.sample_prop(
                &host.source.skeleton,
                &host.source.globals,
                clip.map(AsRef::as_ref),
                seq.map_or(0., |s| s.1),
                global_time,
                Some((host.world, camera)),
            )?;
            let basis = Mat4::from_cols(
                Vec3::NEG_Z.extend(0.),
                Vec3::NEG_X.extend(0.),
                Vec3::Y.extend(0.),
                Vec4::W,
            );
            for (i, &node) in host.joints.iter().enumerate() {
                let parent = host.source.skeleton.bones[i].parent;
                let local = if parent >= 0 {
                    models[parent as usize].inverse() * models[i]
                } else {
                    models[i]
                };
                let matrix = basis * local * basis.inverse();
                // Exact affine publication retains source shears/zero-scale eyes;
                // no decomposition is needed for these exclusively owned joints.
                scene.set_node_local_affine_override(node, Some(Affine3A::from_mat4(matrix)));
            }
            state.models = models;
        }
        Ok(())
    }
    pub fn drain_sounds(&mut self) -> Vec<SoundEvent> {
        std::mem::take(&mut self.events)
    }
    pub fn frames(&self) -> Vec<Frame> {
        self.hosts
            .iter()
            .map(|(key, host)| {
                let s = host.state.lock().expect("doodad pose poisoned");
                Frame {
                    key: key.clone(),
                    sequence: s.clock.sequence(),
                    global_time: s.global_time,
                    drawn: s.clock.active,
                    alpha: 1.,
                    palette: (!s.models.is_empty()).then(|| {
                        s.models
                            .iter()
                            .zip(&host.source.skeleton.bones)
                            .map(|(m, b)| *m * Mat4::from_translation(-Vec3::from(b.pivot)))
                            .collect()
                    }),
                }
            })
            .collect()
    }
    pub fn stats(&self) -> Value {
        json!({"hosts":self.hosts.len(),"rigged":self.hosts.values().filter(|h|h.source.tier()!=DoodadTier::Static).count(),
        "clock_only":self.hosts.values().filter(|h|h.source.tier()==DoodadTier::Static).count(),
        "errors":self.hosts.iter().filter_map(|(k,h)|h.state.lock().ok()?.error.clone().map(|e|(k,e))).collect::<Vec<_>>()})
    }
}
pub fn material_reader(
    scene: &Scene,
    root: NodeHandle,
) -> Option<Arc<dyn Fn() -> Option<(usize, f32)> + Send + Sync>> {
    let id = format!("source-doodad-{root:?}");
    let instance = scene.behavior_instances().find(|b| b.metadata().id == id)?;
    let state = (instance.logic() as &dyn std::any::Any)
        .downcast_ref::<Reader>()?
        .0
        .clone();
    Some(Arc::new(move || state.lock().ok()?.clock.sequence()))
}
pub fn has_player(metadata: &Value) -> bool {
    serde_json::from_value::<DoodadAnimation>(metadata["source_doodad_animation"].clone())
        .is_ok_and(|a| a.tier() == DoodadTier::FirstSeq)
}

pub fn model_has_player(model: &menilla_assets::DecodedModel) -> bool {
    model.source_rig.as_ref().map_or_else(
        || has_player(&model.metadata),
        |rig| {
            Source {
                rig: rig.clone(),
                idle_id: model.metadata["menilla_idle_animation"]
                    .as_u64()
                    .unwrap_or(0) as u16,
            }
            .tier()
                == DoodadTier::FirstSeq
        },
    )
}

pub fn model_has_rig(model: &menilla_assets::DecodedModel) -> bool {
    model.source_rig.as_ref().map_or_else(
        || has_rig(&model.metadata),
        |rig| {
            Source {
                rig: rig.clone(),
                idle_id: model.metadata["menilla_idle_animation"]
                    .as_u64()
                    .unwrap_or(0) as u16,
            }
            .tier()
                != DoodadTier::Static
        },
    )
}

pub fn has_rig(metadata: &Value) -> bool {
    serde_json::from_value::<DoodadAnimation>(metadata["source_doodad_animation"].clone())
        .is_ok_and(|a| a.tier() != DoodadTier::Static)
}
