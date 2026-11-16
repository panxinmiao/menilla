//! Source-local M2 torso layering on Myth's imported skin hierarchy.
//! Adapted from pinned benilla model.rs, rig_anim/pose.rs and creature_anim/driver.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! The source hierarchy is evaluated BEFORE imported-local conversion; a model-space masked
//! blend would sever the torso from the live pelvis. This late behavior runs
//! after Myth's clock/animation update and before world matrices and skinning.
//! Full-body transitions and strafe countertwist share this source pose path.
//! Transitions retain the pinned Bevy
//! greedy weight semantics, including redistribution on interrupted fades.
pub mod offworld;
use anyhow::{ensure, Context, Result};
use benilla_formats::{
    parse_m2_animations, parse_m2_global_sequence_bones, parse_m2_skeleton, GlobalSeqBone,
    ModelAnimation, Skeleton,
};
use myth::{
    prelude::*,
    resources::Input,
    scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// Counterfactual diagnostics are separate from the actual pose writer. Tests
/// retain them by default; motion captures may disable their reference work.
#[inline]
fn pose_audits_enabled() -> bool {
    #[cfg(any(test, feature = "pose-audits"))]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var("MENILLA_POSE_AUDITS").as_deref() != Ok("0"))
    }
    #[cfg(not(any(test, feature = "pose-audits")))]
    {
        false
    }
}

pub use crate::runtime::pose::math;
#[cfg(any(test, feature = "test-support"))]
use math::compose;
use math::{decompose_safe, sample_locals};
#[cfg(any(test, feature = "test-support"))]
mod transition;
#[cfg(any(test, feature = "test-support"))]
pub use transition::{BaseSample, BaseTransitions};
mod events;
pub use events::CastAnimationEvent;
#[cfg(any(test, feature = "test-support"))]
pub use events::CastEventState;
pub use events::MissileReleaseFrame;
mod native_events;
mod source_driver;
pub use native_events::NativeAttackEvents;
mod appearance_rig;
pub use appearance_rig::PreparedFootsteps;
pub use appearance_rig::{PreparedAppearanceRig, PreparedPortraitCamera};

#[cfg(any(test, feature = "test-support"))]
const OVERLAY_WEIGHT: f32 = 8.;
#[cfg(any(test, feature = "test-support"))]
const RELEASE_FADE: f32 = 0.150;

/// UI file panes share the source M2 pose kernel, but have their own scene clock
/// and deliberately do not apply world-camera billboard bones (`ui_models::build_tile`).
pub fn sample_offworld_palette(
    skeleton: &Skeleton,
    clip: Option<&ModelAnimation>,
    globals: &[GlobalSeqBone],
    cursor: f32,
    clock: f32,
) -> Result<Vec<Mat4>> {
    let mut locals = clip.map_or_else(
        || math::rest_locals(skeleton),
        |a| math::sample_locals(skeleton, a, cursor),
    );
    math::apply_globals(&mut locals, globals, clock);
    let pose = math::compose_with_view(skeleton, &locals, None)?;
    Ok(pose
        .into_iter()
        .zip(&skeleton.bones)
        .map(|(p, b)| p * Mat4::from_translation(-Vec3::from_array(b.pivot)))
        .collect())
}

/// Camera facts supplied by the owning scene; no independent camera or clock.
pub use menilla_assets::billboard::CameraFrame;

pub struct ActorPoseSource {
    pub source: String,
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    pub clips: BTreeMap<String, Arc<ModelAnimation>>,
    // Full source sequences are immutable and much larger than the active
    // clip mapping. Changing equipment or entering a map must not clone them.
    pub animations: Arc<Vec<Arc<ModelAnimation>>>,
    pub upper_root: Option<usize>,
    pub upper_mask: Vec<bool>,
}

impl ActorPoseSource {
    /// Cold source kits for asynchronous platform prefetch; reads only the
    /// already-decoded event bank, never the MPQ or a sampled pose.
    pub fn sound_kit_ids(&self) -> Vec<u32> {
        self.animations
            .iter()
            .flat_map(|clip| &clip.events)
            .filter(|event| {
                benilla_formats::doodad_animation::sound_event(event.ident) && event.data != 0
            })
            .map(|event| event.data)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    /// Build the runtime view from the canonical worker-decoded source rig.
    /// No MPQ read or second source decode is needed on the render thread.
    pub fn from_prepared_rig(
        source: &str,
        model: &Value,
        cast_alias: Option<&str>,
        rig: &menilla_assets::PreparedRig,
    ) -> Result<Arc<Self>> {
        let skeleton = rig.skeleton.clone();
        ensure!(!skeleton.bones.is_empty(), "empty source actor skeleton");
        for (i, bone) in skeleton.bones.iter().enumerate() {
            ensure!(
                bone.parent < 0 || (bone.parent as usize) < i,
                "actor bone {i} has non-topological parent"
            );
        }
        let animations = Arc::clone(&rig.animations);
        let mut clips = BTreeMap::new();
        for row in model["validation"]["animations"]
            .as_array()
            .context("actor sequence metadata missing")?
        {
            let name = row["name"]
                .as_str()
                .context("actor animation name missing")?;
            let sequence = row["sequence_index"]
                .as_u64()
                .context("actor sequence slot missing")? as usize;
            let clip = animations
                .iter()
                .find(|clip| clip.seq_index == sequence)
                .with_context(|| format!("source sequence {sequence} for {name} missing"))?;
            clips.insert(name.to_owned(), clip.clone());
        }
        if let Some(aliases) = model["clips"].as_object() {
            for (name, canonical) in aliases {
                if let Some(clip) = canonical
                    .as_str()
                    .and_then(|canonical| clips.get(canonical))
                    .cloned()
                {
                    clips.insert(name.clone(), clip);
                }
            }
        }
        if let Some(alias) = cast_alias {
            clips.insert(
                "cast".into(),
                clips
                    .get(alias)
                    .context("source cast alias missing")?
                    .clone(),
            );
        }
        let upper_root = skeleton
            .bones
            .iter()
            .position(|b| b.key_bone == 4)
            .or_else(|| skeleton.bones.iter().position(|b| b.key_bone == 6));
        let upper_mask = (0..skeleton.bones.len())
            .map(|i| upper_root.is_some_and(|root| in_subtree(&skeleton, i, root)))
            .collect();
        Ok(Arc::new(Self {
            source: source.into(),
            skeleton,
            globals: rig.globals.clone(),
            clips,
            animations,
            upper_root,
            upper_mask,
        }))
    }

    pub fn from_source_bytes(
        source: &str,
        model: &Value,
        cast_alias: Option<&str>,
        bytes: &[u8],
    ) -> Result<Arc<Self>> {
        let skeleton = parse_m2_skeleton(&bytes)?;
        let all: Vec<_> = parse_m2_animations(&bytes)
            .into_iter()
            .map(Arc::new)
            .collect();
        ensure!(!skeleton.bones.is_empty(), "empty source actor skeleton");
        for (i, bone) in skeleton.bones.iter().enumerate() {
            ensure!(
                bone.parent < 0 || (bone.parent as usize) < i,
                "actor bone {i} has non-topological parent"
            );
        }
        let mut clips = BTreeMap::new();
        for check in model["validation"]["animations"]
            .as_array()
            .context("actor sequence metadata missing")?
        {
            let name = check["name"]
                .as_str()
                .context("actor animation name missing")?;
            let sequence = check["sequence_index"]
                .as_u64()
                .context("actor sequence slot missing")? as usize;
            let clip = all
                .iter()
                .find(|clip| clip.seq_index == sequence)
                .with_context(|| format!("source sequence {sequence} for {name} missing"))?;
            clips.insert(name.to_owned(), clip.clone());
        }
        if let Some(alias) = cast_alias {
            let swing = clips
                .get(alias)
                .context("source cast alias missing")?
                .clone();
            clips.insert("cast".into(), swing);
        }
        ensure!(clips.contains_key("cast"), "source cast sequence missing");
        let upper_root = skeleton
            .bones
            .iter()
            .position(|b| b.key_bone == 4)
            .or_else(|| skeleton.bones.iter().position(|b| b.key_bone == 6));
        let upper_mask = (0..skeleton.bones.len())
            .map(|i| upper_root.is_some_and(|root| in_subtree(&skeleton, i, root)))
            .collect();
        Ok(Arc::new(Self {
            source: source.to_owned(),
            skeleton,
            globals: parse_m2_global_sequence_bones(&bytes),
            clips,
            animations: Arc::new(all),
            upper_root,
            upper_mask,
        }))
    }

    /// Rebind authored clip names after changing the visible weapon. The raw
    /// body and rig stay the same; no MPQ decode or gameplay state is repeated.
    pub fn rebind(&self, model: &Value, cast_alias: Option<&str>) -> Result<Arc<Self>> {
        ensure!(
            model["source_m2"]
                .as_str()
                .is_some_and(|path| path.eq_ignore_ascii_case(&self.source)),
            "Actor source body changed; a newly prepared source rig is required"
        );
        let mut clips = self.clips.clone();
        // The previous weapon's optional release must not survive a new loadout
        // with no source substitute visual (or a class switch).
        clips.remove("ranged");
        for row in model["validation"]["animations"]
            .as_array()
            .context("appearance clip metadata missing")?
        {
            let name = row["name"]
                .as_str()
                .context("appearance clip name missing")?;
            let sequence = row["sequence_index"]
                .as_u64()
                .context("appearance sequence missing")? as usize;
            let clip = self
                .animations
                .iter()
                .find(|clip| clip.seq_index == sequence)
                .with_context(|| format!("appearance sequence {sequence} missing"))?;
            clips.insert(name.into(), clip.clone());
        }
        if let Some(alias) = cast_alias {
            clips.insert(
                "cast".into(),
                clips.get(alias).context("cast alias clip missing")?.clone(),
            );
        }
        Ok(Arc::new(Self {
            source: self.source.clone(),
            skeleton: self.skeleton.clone(),
            globals: self.globals.clone(),
            clips,
            animations: self.animations.clone(),
            upper_root: self.upper_root,
            upper_mask: self.upper_mask.clone(),
        }))
    }

    pub fn install_with_camera(
        self: &Arc<Self>,
        scene: &mut Scene,
        root: NodeHandle,
        camera: Option<CameraFrame>,
    ) -> Result<ActorPoseHandle> {
        let mixer = scene
            .animation_mixers
            .get(root)
            .context("actor mixer missing")?;
        let mut joints = Vec::with_capacity(self.skeleton.bones.len());
        for i in 0..self.skeleton.bones.len() {
            let name = format!("m2_bone_{i}");
            let node = mixer
                .rig()
                .bones
                .iter()
                .copied()
                .find(|&h| scene.name(h) == Some(name.as_str()))
                .with_context(|| format!("imported actor missing {name}"))?;
            joints.push(node);
        }
        // Native models with parent-frame flags retain their hierarchy. Older
        // unflagged imports are flat. The pose is model-space in both cases;
        // resolve the actual imported parent instead of assuming flat joints.
        let parents = joints
            .iter()
            .map(|&joint| {
                scene
                    .node(joint)
                    .and_then(|node| node.parent())
                    .and_then(|parent| joints.iter().position(|&bone| bone == parent))
            })
            .collect();
        // Real actions retain clocks and event intervals. The source-local
        // owner below is the sole body sampler and affine palette writer.
        scene
            .animation_mixers
            .get_mut(root)
            .context("actor mixer missing")?
            .set_pose_evaluation_enabled(false);
        let state = Arc::new(Mutex::new(State {
            root: Some(root),
            ..Default::default()
        }));
        let mut metadata = BehaviorMetadata::new(format!("wow-actor-pose-{root:?}"));
        metadata.owner = BehaviorOwner::Node(root);
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene.add_behavior(
            metadata,
            PoseBehavior {
                source: Arc::clone(self),
                root,
                joints,
                parents,
                state: Arc::clone(&state),
                previous_rotations: vec![Quat::IDENTITY; self.skeleton.bones.len()],
                camera: Mutex::new(camera),
            },
        )?;
        let material_state = Arc::clone(&state);
        crate::runtime::pose::install_material_reader(
            scene,
            root,
            Arc::new(move || material_state.lock().ok()?.material_sequence),
        )?;
        // This behavior evaluates all source parent arms as part of the mixed
        // hierarchy and publishes exact affine locals. It is the sole writer
        // for this character rig; ordinary actors still use the generic palette.
        Ok(ActorPoseHandle {
            source: Arc::clone(self),
            state,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn evaluate(&self, base: &str, time: f32, clock: &CastClock) -> Result<(Vec<Mat4>, f32)> {
        let animation = self
            .clips
            .get(base)
            .with_context(|| format!("unmapped base pose {base}"))?;
        let mut locals = sample_locals(&self.skeleton, animation, time);
        let overlays = clock.samples();
        let base_model = if overlays.is_empty() {
            None
        } else {
            let mut plain = locals.clone();
            math::apply_globals(&mut plain, &self.globals, clock.time);
            Some(compose(&self.skeleton, &plain)?)
        };
        for (name, age, weight) in clock.named_samples() {
            let cast = &self.clips[name];
            let overlay = sample_locals(&self.skeleton, cast, age.min(cast.duration));
            for (i, local) in locals.iter_mut().enumerate() {
                if self.upper_mask[i] {
                    local.accumulate(&overlay[i], weight);
                }
            }
        }
        math::apply_globals(&mut locals, &self.globals, clock.time);
        let model = compose(&self.skeleton, &locals)?;
        let mut lower_error = 0.0f32;
        if let Some(base_model) = base_model {
            for (i, (posed, base)) in model.iter().zip(base_model).enumerate() {
                if !self.upper_mask[i] {
                    lower_error = lower_error.max(matrix_error(*posed, base));
                }
            }
        }
        Ok((model, lower_error))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn evaluate_layers(
        &self,
        bases: &[BaseSample],
        clock: &CastClock,
        gap: f32,
        previous: Option<&[math::Local]>,
    ) -> Result<(Vec<Mat4>, Vec<math::Local>, f32)> {
        self.evaluate_layers_with_view(bases, clock, gap, previous, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn evaluate_layers_with_view(
        &self,
        bases: &[BaseSample],
        clock: &CastClock,
        gap: f32,
        previous: Option<&[math::Local]>,
        view: Option<(Affine3A, Affine3A)>,
    ) -> Result<(Vec<Mat4>, Vec<math::Local>, f32)> {
        let first = bases.first().context("no weighted base animation")?;
        let template = sample_locals(&self.skeleton, &self.clips[&first.name], first.time);
        let mut locals: Vec<_> = template.iter().map(math::Local::empty).collect();
        // Source graph allocates nodes in sequence order, then full-body and
        // upper-body twins. Match pose.rs' ascending-node property fold.
        let mut contributions: Vec<_> = bases
            .iter()
            .map(|b| (b.node, false, b.name.as_str(), b.time, b.weight))
            .collect();
        for (name, time, weight) in clock.named_samples() {
            contributions.push((self.clips[name].seq_index, true, name, time, weight));
        }
        contributions.sort_by_key(|c| (c.0, c.1));
        for (_, masked, name, time, weight) in contributions {
            let clip = self
                .clips
                .get(name)
                .with_context(|| format!("unmapped base {name}"))?;
            let sampled = sample_locals(&self.skeleton, clip, time.min(clip.duration));
            for (i, local) in locals.iter_mut().enumerate() {
                if !masked || self.upper_mask[i] {
                    local.accumulate(&sampled[i], weight);
                }
            }
        }
        if let Some(previous) = previous {
            for (local, previous) in locals.iter_mut().zip(previous) {
                local.keep_unkeyed(previous);
            }
        }
        math::apply_globals(&mut locals, &self.globals, clock.time);
        // Save before PosePost: a paused/static key can never accumulate twist.
        let animated = locals.clone();
        math::apply_twist(&self.skeleton, &mut locals, gap);
        let models = math::compose_with_view(&self.skeleton, &locals, view)?;
        // Compare untouched lower-body joints against the identical blended base,
        // not against one of its moving endpoints.
        let mut plain: Vec<_> = template.iter().map(math::Local::empty).collect();
        for base in bases {
            let sampled = sample_locals(&self.skeleton, &self.clips[&base.name], base.time);
            for (local, sample) in plain.iter_mut().zip(sampled) {
                local.accumulate(&sample, base.weight);
            }
        }
        if let Some(previous) = previous {
            for (local, previous) in plain.iter_mut().zip(previous) {
                local.keep_unkeyed(previous);
            }
        }
        math::apply_globals(&mut plain, &self.globals, clock.time);
        let plain = math::compose_with_view(&self.skeleton, &plain, view)?;
        let lower_error = models
            .iter()
            .zip(plain)
            .enumerate()
            .filter(|(i, _)| !self.upper_mask[*i])
            .map(|(_, (a, b))| matrix_error(*a, b))
            .fold(0., f32::max);
        Ok((models, animated, lower_error))
    }
}

pub struct ActorPoseHandle {
    source: Arc<ActorPoseSource>,
    state: Arc<Mutex<State>>,
}

impl ActorPoseHandle {
    pub fn set_conform_carrier(&self, carrier: Option<NodeHandle>) {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .conform_carrier = carrier;
    }
    pub fn drain_model_shake_events(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_model_shakes())
    }
    /// Complete actual base/overlay markers, including dead-body $DTH. This
    /// reader is independent of audio, footstep, shake and missile ownership.
    pub fn drain_model_markers(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_model_markers())
    }
    /// Independent PendingImpacts reader of the same actual base/overlay scan.
    pub fn drain_melee_markers(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_melee_markers())
    }
    /// Independent actual $xL*/$xR* crossings; never consumes FSD or shake events.
    pub fn drain_footplant_events(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_footplants())
    }
    /// Original M2 sequence and cursor selected from this frame's weighted
    /// base clips. Masked cast overlays never select a material sequence.
    pub fn material_sequence(&self) -> Option<(usize, f32)> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .material_sequence
    }

    /// Source Swing-over-Jump/Fall keeps its full-body cast until the special
    /// changes. This inhibits only an existing cast's locomotion transplant;
    /// fresh one-shot requests still route from their current movement flags.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_airborne_base(&self, held: bool) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.clock.hold_airborne_base = held;
    }

    /// Called before the World replaces/restarts the Myth base action. Source
    /// blendTime belongs to the incoming clip. Only an airborne exit freezes
    /// the outgoing source cursor; ordinary cross-fades keep both clocks alive.
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_base(
        &self,
        scene: &Scene,
        next: &str,
        restart: bool,
        freeze_outgoing: bool,
    ) -> Result<()> {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        if !state.alive {
            state.transitions.clear();
            return Ok(());
        }
        let target = self
            .source
            .clips
            .get(next)
            .with_context(|| format!("unmapped base {next}"))?;
        let root = state.root.context("actor pose owner missing")?;
        let mixer = scene
            .animation_mixers
            .get(root)
            .context("actor mixer missing")?;
        let Some(old) = mixer.actions().map(|(_, a)| a).find(|a| a.enabled) else {
            return Ok(());
        };
        if old.clip().name == next && !restart {
            return Ok(());
        }
        let source = self
            .source
            .clips
            .get(&old.clip().name)
            .with_context(|| format!("unmapped outgoing base {}", old.clip().name))?;
        state.transitions.arm(
            BaseSample::from_action(old, source.seq_index),
            target.seq_index,
            target.blend_time.max(0.),
            freeze_outgoing,
        );
        Ok(())
    }

    /// `wrap(aim - rendered root yaw)`, in Myth radians. A stationary paused
    /// presentation retains its last gap, while death disarms both channels.
    pub fn set_body_twist(&self, gap: f32) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        if !state.alive {
            state.yaw_gap = 0.;
            return;
        }
        if state.frame_dt == 0. && state.frames > 0 {
            return;
        }
        use std::f32::consts::{PI, TAU};
        state.yaw_gap = if gap.is_finite() {
            PI - (PI - gap).rem_euclid(TAU)
        } else {
            0.
        };
    }

    /// The native source body_pose write is per actual frame, including the
    /// valid zero-delta ceiling branch. It owns no additional clock or pose.
    pub fn set_source_body_twist(&self, gap: f32, mounted: bool) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.twist_mounted = mounted;
        use std::f32::consts::{PI, TAU};
        state.yaw_gap = if state.alive && gap.is_finite() {
            PI - (PI - gap).rem_euclid(TAU)
        } else {
            0.
        };
    }

    /// Source AnimParked holds only pose/global writes. The real source action
    /// clocks and one-shot state still advance; MORE_AUDIBLE alone keeps scans.
    pub fn set_source_lod(&self, parked: bool, more_audible: bool) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.pose_parked = parked;
        state.more_audible = more_audible;
    }
    /// fire_anim_events queries the current template flag in Update, while
    /// AnimParked remains the preceding PostUpdate election. Do not advance or
    /// rewrite that election when the current template record lands.
    pub fn set_source_event_audible(&self, more_audible: bool) {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .more_audible = more_audible;
    }

    /// Once per WorldView update. dt is the existing presentation dt (zero when
    /// paused); a release is an animation request only and never consumes the FX.
    /// Returns whether a fresh one-shot was accepted, for the stationary base route.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sync(&self, dt: f32, cast_release: bool, layered: bool, alive: bool) -> bool {
        self.sync_with_melee(dt, cast_release, layered, alive, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_with_melee(
        &self,
        dt: f32,
        cast_release: bool,
        layered: bool,
        alive: bool,
        melee: bool,
    ) -> bool {
        self.sync_with_clip(
            dt,
            cast_release.then_some(if melee { "melee" } else { "cast" }),
            layered,
            alive,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sync_with_clip(
        &self,
        dt: f32,
        release: Option<&'static str>,
        layered: bool,
        alive: bool,
    ) -> bool {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.frame_dt = if dt.is_finite() {
            dt.clamp(0., 0.25)
        } else {
            0.
        };
        state.alive = alive;
        if !alive {
            state.transitions.clear();
            state.yaw_gap = 0.;
            state.previous_animated = None;
            state.events.clear();
            state.missile_events.clear();
        }
        let name = state
            .clock
            .live
            .map_or(release.unwrap_or("cast"), |cast| cast.clip);
        let cast = &self.source.clips[name];
        let accepted = state.clock.sync_with_clip(
            dt,
            release.is_some(),
            layered && self.source.upper_root.is_some(),
            alive,
            cast.duration,
            cast.blend_time,
            name,
        );
        if accepted {
            let instance = state.clock.accepted;
            state.missile_events.clear();
            state.missile_events.bind(instance, 0);
        }
        accepted
    }

    /// Read the production source driver's current frame without paying its
    /// independent missile marker debt. Use missile_release_sample to consume.
    pub fn missile_release_frame(&self) -> MissileReleaseFrame {
        let state = self.state.lock().expect("actor pose state poisoned");
        state.source_driver.as_ref().map_or_else(
            || MissileReleaseFrame {
                owner: state.root,
                ..Default::default()
            },
            |source| source.missile_frame_snapshot(state.root),
        )
    }

    pub fn missile_release_sample(&self) -> (MissileReleaseFrame, Vec<CastAnimationEvent>) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        let root = state.root;
        if let Some(source) = &mut state.source_driver {
            return source.missile_frame(root);
        }
        #[cfg(not(any(test, feature = "test-support")))]
        return (MissileReleaseFrame::default(), vec![]);
        #[cfg(any(test, feature = "test-support"))]
        {
            let events = state.missile_events.drain();
            let frame = MissileReleaseFrame {
                owner: state.root,
                instance: state.clock.accepted,
                has_animation: self.source.clips.contains_key("ranged"),
                live: state.alive && state.clock.live.is_some(),
                ended: state.clock.live.is_none() && state.clock.event_sample.is_some(),
                prop_markers: events
                    .iter()
                    .filter_map(|e| {
                        let (body_animation, remaining) = e.source_animation?;
                        [*b"$BWP", *b"$BWR"].contains(&e.ident).then_some(
                            crate::runtime::source_equipment::Marker {
                                ident: e.ident,
                                body_animation,
                                remaining: Some(remaining),
                            },
                        )
                    })
                    .collect(),
                ..Default::default()
            };
            (frame, events)
        }
    }

    pub fn missile_fallback_marker(&self) -> Option<(u16, [f32; 3])> {
        [*b"$CSL", *b"$CSR", *b"$CST"]
            .into_iter()
            .find_map(|ident| {
                let event = self
                    .source
                    .animations
                    .iter()
                    .flat_map(|a| &a.events)
                    .find(|e| e.ident == ident)?;
                let bone = self.source.skeleton.bones.get(event.bone as usize)?;
                let p = Vec3::from_array(event.position) - Vec3::from_array(bone.pivot);
                Some((event.bone, [-p.y, p.z, -p.x]))
            })
    }

    /// Bind only a one-shot accepted by `sync`, never a suppressed auto-cast.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_attack(&self, attack_id: u64) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        let instance = state.clock.accepted;
        state.events.bind(instance, attack_id);
    }

    /// Consumed after AfterAnimation and derived bone world matrices are ready.
    pub fn drain_cast_events(&self) -> Vec<CastAnimationEvent> {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        if let Some(source) = &mut state.source_driver {
            return source.drain_audio();
        }
        #[cfg(any(test, feature = "test-support"))]
        return state.events.drain();
        #[cfg(not(any(test, feature = "test-support")))]
        Vec::new()
    }

    /// Source $FSD crossings from the same actual base/overlay event lanes.
    pub fn drain_footstep_events(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_footsteps())
    }

    /// Independent CSD/ESD/TRD/FD/wing vocal drain from the same source tracks.
    /// This reader does not consume model, combat, footstep or missile queues.
    pub fn drain_vocal_events(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_vocals())
    }
    /// Independent SND/DSO/DSL/DSE drain from the same base/overlay crossings.
    pub fn drain_sound_events(&self) -> Vec<CastAnimationEvent> {
        self.state
            .lock()
            .expect("actor pose state poisoned")
            .source_driver
            .as_mut()
            .map_or_else(Vec::new, |source| source.drain_sounds())
    }

    pub fn stats(&self) -> Value {
        let state = self.state.lock().expect("actor pose state poisoned");
        let audits = pose_audits_enabled();
        let (spine, head) = math::twist_shares(state.yaw_gap);
        let twist_shares = (if state.twist_mounted { 0. } else { spine }, head);
        let mut report = json!({
            "source":self.source.source,"backend":"pinned source local pose -> Myth affine hierarchy",
            "upper_root":self.source.upper_root,"upper_bones":self.source.upper_mask.iter().filter(|x|**x).count(),
            "bones":self.source.skeleton.bones.len(),"base_clip":state.base,
            "frames":state.frames,"layered_frames":state.layered_frames,
            "pose_audits_enabled":audits,
            "max_lower_body_error":audits.then_some(state.lower_error),
            "max_trs_residual":audits.then_some(state.trs_error),
            "error":state.error,"body_yaw_gap":state.yaw_gap,
            "twist_shares":twist_shares,"twist_mounted":state.twist_mounted,
            "source_ticks":state.source_ticks,"parked_pose_frames":state.parked_pose_frames,
            "pose_parked":state.pose_parked,"more_audible":state.more_audible
        });
        #[cfg(any(test, feature = "test-support"))]
        if state.source_driver.is_none() {
            report["accepted_casts"] = json!(state.clock.accepted);
            report["deduplicated_casts"] = json!(state.clock.deduplicated);
            report["transplants"] = json!(state.clock.transplants);
            report["overlay_active"] = json!(!state.clock.samples().is_empty());
            report["base_transitions"] = state.transitions.stats();
            report["animation_events"] = state.events.stats();
        }
        if let Some(source) = &state.source_driver {
            for (key, value) in source.stats().as_object().unwrap() {
                report[key] = value.clone();
            }
            report["clock_contract"] = json!(
                "actual Myth actions; source modes, transitions, variation and event crossings"
            );
        }
        report
    }
}

#[derive(Clone, Copy)]
#[cfg(any(test, feature = "test-support"))]
pub struct Cast {
    pub age: f32,
    pub masked: bool,
    pub clip: &'static str,
}
#[derive(Clone, Copy)]
#[cfg(any(test, feature = "test-support"))]
pub struct Fade {
    pub outgoing: Option<Cast>,
    pub left: f32,
    pub total: f32,
}

#[derive(Default, Clone)]
#[cfg(any(test, feature = "test-support"))]
pub struct CastClock {
    pub time: f32,
    pub live: Option<Cast>,
    pub fade: Option<Fade>,
    pub accepted: u64,
    pub deduplicated: u64,
    pub transplants: u64,
    pub hold_airborne_base: bool,
    /// The current live sample including its final frame. Fading outgoing casts
    /// do not own a new event interval and cannot replay a swing or impact.
    pub event_sample: Option<Cast>,
}
#[cfg(any(test, feature = "test-support"))]
impl CastClock {
    #[cfg(any(test, feature = "test-support"))]
    pub fn sync(
        &mut self,
        dt: f32,
        release: bool,
        layered: bool,
        alive: bool,
        duration: f32,
        blend: f32,
    ) -> bool {
        self.sync_with_clip(dt, release, layered, alive, duration, blend, "cast")
    }
    #[allow(clippy::too_many_arguments)]
    pub fn sync_with_clip(
        &mut self,
        dt: f32,
        release: bool,
        layered: bool,
        alive: bool,
        duration: f32,
        blend: f32,
        clip: &'static str,
    ) -> bool {
        self.event_sample = None;
        let dt = if dt.is_finite() {
            dt.clamp(0., 0.25)
        } else {
            0.
        };
        if !alive {
            self.live = None;
            self.fade = None;
            self.hold_airborne_base = false;
            return false;
        }
        self.time += dt;
        let accepted = release && self.live.is_none();
        if release && !accepted {
            self.deduplicated += 1;
        }
        if accepted {
            self.accepted += 1;
            if layered {
                // Re-arm the source key-bone with its incoming blendTime. Preserve
                // a still-dominant outgoing fade, matching op4's lambda > 0.5 guard.
                if self.fade.is_none_or(|f| fade_lambda(f) <= 0.5) {
                    self.fade = Some(Fade {
                        outgoing: None,
                        left: blend.max(0.),
                        total: blend.max(0.),
                    });
                }
            }
            self.live = Some(Cast {
                age: 0.,
                masked: layered,
                clip,
            });
        }
        if let Some(live) = &mut self.live {
            if layered && !live.masked && !self.hold_airborne_base {
                // The live full-body clip transfers at its existing cursor; no
                // restart and no fade on the transplant (`0x5fe919`).
                live.masked = true;
                self.fade = None;
                self.transplants += 1;
            }
            live.age += dt;
            self.event_sample = Some(Cast {
                age: live.age.min(duration),
                masked: live.masked,
                clip: live.clip,
            });
            if live.age >= duration {
                live.age = duration;
                let outgoing = self.live.take();
                if outgoing.is_some_and(|c| c.masked) {
                    self.fade = Some(Fade {
                        outgoing,
                        left: RELEASE_FADE,
                        total: RELEASE_FADE,
                    });
                }
            }
        }
        if let Some(fade) = &mut self.fade {
            fade.left = (fade.left - dt).max(0.);
            if fade.left <= 0. {
                self.fade = None;
            }
        }
        accepted
    }

    pub fn samples(&self) -> Vec<(f32, f32)> {
        self.named_samples()
            .into_iter()
            .map(|(_, age, weight)| (age, weight))
            .collect()
    }

    pub fn named_samples(&self) -> Vec<(&'static str, f32, f32)> {
        let live = self.live.filter(|c| c.masked);
        let mut samples = Vec::with_capacity(2);
        let lambda = self.fade.map_or(0., fade_lambda);
        if let Some(out) = self.fade.and_then(|f| f.outgoing).filter(|c| c.masked) {
            let weight = if live.is_some() {
                OVERLAY_WEIGHT * lambda
            } else {
                OVERLAY_WEIGHT * lambda / (1. + OVERLAY_WEIGHT * (1. - lambda))
            };
            if weight > 0. {
                samples.push((out.clip, out.age, weight));
            }
        }
        if let Some(live) = live {
            let weight = OVERLAY_WEIGHT * (1. - lambda);
            if weight > 0. {
                samples.push((live.clip, live.age, weight));
            }
        }
        samples
    }
}
#[cfg(any(test, feature = "test-support"))]
fn fade_lambda(f: Fade) -> f32 {
    let t = if f.total > 0. {
        (f.left / f.total).clamp(0., 1.)
    } else {
        0.
    };
    (3. - 2. * t) * t * t
}

#[derive(Default)]
struct State {
    source_driver: Option<source_driver::SourceState>,
    #[cfg(any(test, feature = "test-support"))]
    clock: CastClock,
    base: String,
    frames: u64,
    layered_frames: u64,
    lower_error: f32,
    trs_error: f32,
    error: Option<String>,
    root: Option<NodeHandle>,
    conform_carrier: Option<NodeHandle>,
    alive: bool,
    frame_dt: f32,
    #[cfg(any(test, feature = "test-support"))]
    transitions: BaseTransitions,
    yaw_gap: f32,
    twist_mounted: bool,
    pose_parked: bool,
    more_audible: bool,
    source_ticks: u64,
    parked_pose_frames: u64,
    previous_animated: Option<Vec<math::Local>>,
    #[cfg(any(test, feature = "test-support"))]
    events: CastEventState,
    #[cfg(any(test, feature = "test-support"))]
    missile_events: CastEventState,
    material_sequence: Option<(usize, f32)>,
}
struct PoseBehavior {
    source: Arc<ActorPoseSource>,
    root: NodeHandle,
    joints: Vec<NodeHandle>,
    parents: Vec<Option<usize>>,
    state: Arc<Mutex<State>>,
    previous_rotations: Vec<Quat>,
    camera: Mutex<Option<CameraFrame>>,
}

/// Both install orders are supported: generic billboards may be attached
/// before the source pose, or the live camera may be supplied afterwards.
pub fn bind_billboard_camera(scene: &Scene, root: NodeHandle, camera: CameraFrame) {
    let id = format!("wow-actor-pose-{root:?}");
    if let Some(pose) = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<PoseBehavior>())
    {
        *pose.camera.lock().expect("actor camera poisoned") = Some(camera);
    }
}

/// Read the material sequence from the same weighted base samples that pose
/// the bones. Capturing the shared readback avoids re-querying behaviors while
/// Myth has temporarily removed its active callbacks during phase execution.
pub fn material_sequence_reader(
    scene: &Scene,
    root: NodeHandle,
) -> Option<std::sync::Arc<dyn Fn() -> Option<(usize, f32)> + Send + Sync>> {
    let id = format!("wow-actor-pose-{root:?}");
    let state = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<PoseBehavior>())
        .map(|pose| Arc::clone(&pose.state))?;
    Some(Arc::new(move || {
        state
            .lock()
            .expect("actor pose state poisoned")
            .material_sequence
    }))
}
impl SceneLogic for PoseBehavior {
    fn update(&mut self, scene: &mut Scene, _input: &Input, _dt: f32) {
        if self.update_source_driver(scene) {
            return;
        }
        #[cfg(any(test, feature = "test-support"))]
        self.update_reference_pose(scene);
    }
}
#[cfg(any(test, feature = "test-support"))]
impl PoseBehavior {
    fn update_reference_pose(&mut self, scene: &mut Scene) {
        let Some(mixer) = scene.animation_mixers.get(self.root) else {
            return;
        };
        let Some(action) = mixer.actions().map(|(_, a)| a).find(|a| a.enabled) else {
            return;
        };
        let name = action.clip().name.clone();
        let action_time = action.time;
        let action_weight = action.weight;
        let mut state = self.state.lock().expect("actor pose state poisoned");
        let clock = state.clock.clone();
        let base_is_cast = clock.event_sample.is_some_and(|sample| {
            self.source
                .clips
                .get(&name)
                .is_some_and(|clip| clip.seq_index == self.source.clips[sample.clip].seq_index)
        });
        let frame_dt = state.frame_dt;
        let result = self
            .source
            .clips
            .get(&name)
            .context("unmapped current base")
            .and_then(|clip| {
                let sample = BaseSample::from_action(action, clip.seq_index);
                let dt = std::mem::take(&mut state.frame_dt);
                let bases = state.transitions.samples(sample, dt);
                // benilla-world/doodad_anim/mat_anim.rs::playing_seq chooses
                // the heaviest base clip, not a blend of material samples.
                state.material_sequence = bases
                    .iter()
                    .max_by(|a, b| a.weight.total_cmp(&b.weight))
                    .map(|base| (base.node, base.time));
                let view = if self
                    .source
                    .skeleton
                    .bones
                    .iter()
                    .any(|b| b.billboard.is_some())
                {
                    Some((
                        crate::runtime::source_visibility::live_world(
                            scene,
                            state.conform_carrier.unwrap_or(self.root),
                        )
                        .context("actor model root missing")?,
                        self.camera
                            .lock()
                            .expect("actor camera poisoned")
                            .and_then(|camera| camera.world(scene))
                            .context("billboard actor camera is not attached")?,
                    ))
                } else {
                    None
                };
                let (models, animated, error) = self.source.evaluate_layers_with_view(
                    &bases,
                    &clock,
                    state.yaw_gap,
                    state.previous_animated.as_deref(),
                    view,
                )?;
                state.previous_animated = Some(animated);
                Ok((models, error))
            });
        let (model, lower_error) = match result {
            Ok(result) => result,
            Err(error) => {
                state.error = Some(error.to_string());
                return;
            }
        };
        let c = math::basis();
        let ci = c.inverse();
        for (i, node) in self.joints.iter().enumerate() {
            let matrix = c * imported_local(&model, self.parents[i], i) * ci;
            let (scale, rotation, position) = decompose_safe(matrix, self.previous_rotations[i]);
            if !scale.is_finite() || !rotation.is_finite() || !position.is_finite() {
                state.error = Some(format!("nonfinite mixed actor bone {i}"));
                return;
            }
            self.previous_rotations[i] = rotation;
            state.trs_error = state.trs_error.max(matrix_error(
                matrix,
                Mat4::from_scale_rotation_translation(scale, rotation, position),
            ));
            scene.edit_node_transform(*node, |transform| {
                transform.position = position;
                transform.rotation = rotation;
                transform.scale = scale;
            });
            // Parent-frame replacement can introduce shear. TRS is retained
            // for animation/editing, while skinning receives the exact matrix.
            // This also replaces a prior frame's correction when TRS is unchanged.
            scene.set_node_local_affine_override(*node, Some(Affine3A::from_mat4(matrix)));
        }
        state.base = name;
        state.frames += 1;
        state.layered_frames += u64::from(!clock.samples().is_empty());
        state.lower_error = state.lower_error.max(lower_error);
        if frame_dt > 0. && state.alive {
            if let Some(sample) = clock.event_sample {
                let (time, audible) = if sample.masked {
                    (sample.age, !clock.samples().is_empty())
                } else {
                    (action_time, base_is_cast && action_weight > 0.)
                };
                state.events.sample(
                    &self.source.clips[sample.clip],
                    &self.source.skeleton,
                    clock.accepted,
                    time,
                    sample.masked,
                    audible,
                );
                state.missile_events.sample(
                    &self.source.clips[sample.clip],
                    &self.source.skeleton,
                    clock.accepted,
                    time,
                    sample.masked,
                    audible,
                );
            }
        }
    }
}

fn imported_local(model: &[Mat4], parent: Option<usize>, bone: usize) -> Mat4 {
    parent.map_or(model[bone], |parent| model[parent].inverse() * model[bone])
}

pub use crate::runtime::pose::EquipmentPose;

fn in_subtree(skeleton: &Skeleton, mut i: usize, root: usize) -> bool {
    for _ in 0..skeleton.bones.len() {
        if i == root {
            return true;
        }
        let Some(parent) = skeleton
            .bones
            .get(i)
            .and_then(|b| usize::try_from(b.parent).ok())
        else {
            return false;
        };
        i = parent;
    }
    false
}
pub fn matrix_error(a: Mat4, b: Mat4) -> f32 {
    a.to_cols_array()
        .iter()
        .zip(b.to_cols_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0., f32::max)
}

/// Read-only snapshot for existing pose fixtures; production never enables it.
#[cfg(any(test, feature = "test-support"))]
pub struct PoseAudit {
    pub clock: CastClock,
    pub base: String,
    pub frames: u64,
    pub layered_frames: u64,
    pub lower_error: f32,
    pub trs_error: f32,
    pub error: Option<String>,
    pub yaw_gap: f32,
    pub previous_animated: Option<Vec<math::Local>>,
    pub transition_arms: u64,
}
#[cfg(any(test, feature = "test-support"))]
impl ActorPoseHandle {
    pub fn audit(&self) -> PoseAudit {
        let state = self.state.lock().expect("actor pose state poisoned");
        PoseAudit {
            clock: state.clock.clone(),
            base: state.base.clone(),
            frames: state.frames,
            layered_frames: state.layered_frames,
            lower_error: state.lower_error,
            trs_error: state.trs_error,
            error: state.error.clone(),
            yaw_gap: state.yaw_gap,
            previous_animated: state.previous_animated.clone(),
            transition_arms: state.transitions.arms,
        }
    }
}
