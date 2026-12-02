//! Whole-body arms of a live character pane, from benilla's portrait/panes.rs.
use super::{BoundPose, bind, cursor};
use crate::runtime::{actor_pose::source_driver::GripPoses, pose, wow_material_animation::SceneClock};
use anyhow::{Context, Result};
use benilla_ui::widget::{ANIM_STAND, PaneArm};
use menilla_assets::{
    DecodedModel,
    source_creature_animation::{AnimRng, ModelClip, PreparedAnimations, select::blend_lambda},
};
use myth::{
    prelude::*,
    resources::Input,
    scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase},
};
use std::sync::{Arc, Mutex};

/// The independent clocks of the primary and the blend slot can run the same sequence.
#[derive(Clone, Copy)]
struct Track {
    sequence: usize,
    twin: bool,
    start: f64,
    duration: f32,
    looping: bool,
}
impl Track {
    fn new(clip: &ModelClip, start: f64, twin: bool) -> Self {
        Self {
            sequence: clip.seq_index,
            twin,
            start,
            duration: clip.duration,
            looping: clip.looping,
        }
    }

    fn sample(self, now: f64, weight: f32) -> Sample {
        Sample {
            node: (self.sequence, self.twin),
            seek: cursor(now - self.start, self.duration, self.looping),
            weight,
        }
    }
}

#[derive(Clone, Copy)]
struct Fade {
    track: Track,
    end: f64,
    span: f32,
}
impl Fade {
    fn weight(self, now: f64) -> f32 {
        blend_lambda(((self.end - now) / f64::from(self.span)) as f32)
    }
}

#[derive(Clone, Copy)]
struct Sample {
    // In the source graph a sequence's primary is immediately followed by its blend twin.
    node: (usize, bool),
    seek: f32,
    weight: f32,
}

#[derive(Clone, Copy)]
struct Samples {
    primary: Sample,
    secondary: Option<Sample>,
}
impl Samples {
    fn ordered(self) -> impl Iterator<Item = Sample> {
        let (mut first, mut second) = (Some(self.primary), self.secondary);
        if second.is_some_and(|s| s.node < self.primary.node) {
            std::mem::swap(&mut first, &mut second);
        }
        first.into_iter().chain(second)
    }
    fn material(self) -> (usize, f32) {
        // mat_anim::playing_seq selects one heaviest track. As on native world units,
        // resolve an exact weight tie in graph order.
        let sample = self
            .ordered()
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
            .unwrap();
        (sample.node.0, sample.seek)
    }
}

struct Turn {
    primary: Track,
    fade: Option<Fade>,
    serial: Option<u64>,
    end: Option<f64>,
    completed: bool,
}
impl Turn {
    fn from_idle(clip: &ModelClip) -> Self {
        let mut primary = Track::new(clip, 0., false);
        // BoothMotion::Loop seeds the model's load Stand regardless of its file loop flag.
        primary.looping = true;
        Self {
            primary,
            fade: None,
            serial: None,
            end: None,
            completed: false,
        }
    }

    fn step(
        &mut self,
        selection: &PreparedAnimations,
        arm: PaneArm,
        now: f64,
        rng: &mut AnimRng,
    ) -> Option<u64> {
        let catalog = selection.catalog.as_ref()?;
        if self.serial != Some(arm.serial) {
            let resolved = selection.animations.resolve(arm.anim_id, catalog);
            self.serial = Some(arm.serial);
            self.end = None;
            if let Some(clip) = selection.animations.pick_variation(resolved.id, rng.draw()) {
                let count = rng.replay_count(clip.replay);
                let same_completed = self.completed && clip.seq_index == self.primary.sequence;
                if !arm.blend {
                    self.fade = None;
                } else if !same_completed && self.fade.is_none_or(|f| f.weight(now) <= 0.5) {
                    // 0x7125d6 copies the outgoing primary. Above half weight the existing
                    // secondary keeps both its sequence and its original deadline.
                    self.fade = (clip.blend_time > 0.).then(|| Fade {
                        track: self.primary,
                        end: now + f64::from(clip.blend_time),
                        span: clip.blend_time,
                    });
                }
                let twin = self
                    .fade
                    .is_some_and(|f| f.track.sequence == clip.seq_index && !f.track.twin);
                let start = now - f64::from(arm.offset_ms as f32 / 1000.);
                self.primary = Track::new(clip, start, twin);
                self.end = Some(start + f64::from(clip.duration) * f64::from(count));
                self.completed = false;
            }
        }
        if self.fade.is_some_and(|f| now >= f.end) {
            self.fade = None;
        }
        if self.end.is_some_and(|end| now >= end) {
            self.end = None;
            self.completed = true;
            return self.serial;
        }
        None
    }

    fn samples(&self, now: f64) -> Samples {
        let weight = self.fade.map_or(0., |fade| fade.weight(now));
        Samples {
            primary: self.primary.sample(now, 1. - weight),
            secondary: self.fade.map(|f| f.track.sample(now, weight)),
        }
    }
}

pub(crate) struct PanePlayer {
    selection: PreparedAnimations,
    turn: Turn,
    origin: Option<f64>,
    age: f64,
    output: Arc<Mutex<PanePoseState>>,
}

#[derive(Clone, Copy)]
struct PanePoseState {
    samples: Samples,
    grip: [bool; 2],
}

impl PanePlayer {
    pub(crate) fn set_grip(&self, grip: [bool; 2]) {
        self.output.lock().unwrap().grip = grip;
    }

    pub(crate) fn step(
        &mut self,
        arm: PaneArm,
        now: f64,
        previous_age: f64,
        rng: &mut AnimRng,
    ) -> Option<u64> {
        // The idle has already been visible for previous_age when the first UI arm arrives.
        let origin = *self.origin.get_or_insert(now - previous_age);
        self.age = now - origin;
        let finished = self.turn.step(&self.selection, arm, self.age, rng);
        self.output.lock().unwrap().samples = self.turn.samples(self.age);
        finished
    }

    pub(crate) fn idle_at(&mut self, age: f64) {
        self.output.lock().unwrap().samples = self.turn.samples(age);
    }

    pub(crate) fn age(&self) -> Option<f64> {
        self.origin.map(|_| self.age)
    }
}

/// A source player exists only when the booth's Stand resolves on a real rig. Missing
/// skeletons and sequence directories leave their static mesh and UI copy intact.
pub(crate) fn install(
    scene: &mut Scene,
    root: NodeHandle,
    model: &DecodedModel,
    idle_name: &str,
    clock: &SceneClock,
) -> Result<Option<PanePlayer>> {
    let Some(rig) = model
        .source_rig
        .as_ref()
        .filter(|_| !model.bones.is_empty())
    else {
        return Ok(None);
    };
    if rig.animations.is_empty() {
        return Ok(None);
    }
    if model.metadata.get("source_animation_selection").is_none() {
        // A legacy preview asset can still play its published idle.
        super::install(scene, root, model, idle_name, clock)?;
        return Ok(None);
    }
    let selection = PreparedAnimations::from_metadata(&model.metadata, false)?;
    let anims = &selection.animations;
    let stand = selection
        .catalog
        .as_ref()
        .map_or(ANIM_STAND, |catalog| anims.resolve(ANIM_STAND, catalog).id);
    let Some(idle) = anims.find(stand) else {
        return Ok(None);
    };
    let Some(name) = rig.names.get(&idle.seq_index) else {
        return Ok(None);
    };
    let bound = bind(scene, root, model, name)?;
    let turn = Turn::from_idle(idle);
    let output = Arc::new(Mutex::new(PanePoseState {
        samples: turn.samples(0.),
        grip: [false; 2],
    }));
    scene
        .animation_mixers
        .get_mut(root)
        .context("pane source rig missing")?
        .set_pose_evaluation_enabled(false);
    let material = output.clone();
    pose::install_material_reader(
        scene,
        root,
        Arc::new(move || Some(material.lock().unwrap().samples.material())),
    )?;
    let mut meta = BehaviorMetadata::new(format!("wow-actor-pose-{root:?}"));
    meta.owner = BehaviorOwner::Node(root);
    meta.phase = BehaviorPhase::AfterAnimation;
    scene.add_behavior(
        meta,
        PanePose {
            state: output.clone(),
            grip_poses: GripPoses::from_model(model),
            clock: clock.clone(),
            sampler: pose::math::PoseSampler::new(&rig.skeleton, rig.animations.clone()),
            locals: Vec::new(),
            previous: Vec::new(),
            bound,
        },
    )?;
    menilla_assets::billboard::claim_source_pose_palette(scene, root)?;
    Ok(Some(PanePlayer {
        selection,
        turn,
        origin: None,
        age: 0.,
        output,
    }))
}

struct PanePose {
    state: Arc<Mutex<PanePoseState>>,
    grip_poses: GripPoses,
    bound: BoundPose,
    clock: SceneClock,
    sampler: pose::math::PoseSampler,
    locals: Vec<pose::math::Local>,
    previous: Vec<pose::math::Local>,
}
impl PanePose {
    fn publish(&mut self, scene: &mut Scene) -> Result<()> {
        let state = *self.state.lock().unwrap();
        self.sampler.reset(&mut self.locals);
        for track in state.samples.ordered().filter(|s| s.weight > 0.) {
            self.sampler
                .visit(track.node.0, track.seek, None, |i, value| {
                    self.locals[i].accumulate(value, track.weight);
                });
        }
        self.grip_poses.apply(&mut self.locals, state.grip);
        for (bone, old) in self.locals.iter_mut().zip(&self.previous) {
            bone.keep_unkeyed(old);
        }
        pose::math::apply_globals(
            &mut self.locals,
            &self.bound.source.globals,
            self.clock.now(),
        );
        let matrices = self.sampler.compose_animated(
            &self.bound.source.skeleton,
            &mut self.locals,
            0.,
            false,
            None,
        )?;
        self.bound.write_joints(scene, matrices)?;
        std::mem::swap(&mut self.locals, &mut self.previous);
        Ok(())
    }
}
impl SceneLogic for PanePose {
    fn update(&mut self, scene: &mut Scene, _: &Input, _: f32) {
        if let Err(err) = self.publish(scene) {
            log::error!("Character pane pose: {err:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::source_creature_animation::ModelAnimations;

    fn clip(id: u16, slot: usize, blend: f32) -> ModelClip {
        ModelClip {
            anim_id: id,
            seq_index: slot,
            node: slot,
            upper_node: None,
            looping: true,
            duration: 4.,
            move_speed: 0.,
            blend_time: blend,
            frequency: 32767,
            variation_next: None,
            replay: (1, 1),
            clip_name: format!("seq_{slot}"),
        }
    }
    fn arm(anim_id: u16, serial: u64, blend: bool, offset_ms: u32) -> PaneArm {
        PaneArm {
            anim_id,
            serial,
            blend,
            offset_ms,
        }
    }
    fn model(clips: Vec<ModelClip>) -> PreparedAnimations {
        PreparedAnimations {
            animations: ModelAnimations {
                clips,
                playable_animation_lookup: Vec::new(),
            },
            catalog: Some(benilla_formats::AnimDataCatalog::from_rows([])),
            catalog_diagnostic: None,
        }
    }

    #[test]
    fn shuffled_substitute_retains_the_outgoing_clock_until_half_blended() {
        let mut model = model(vec![clip(0, 0, 0.5)]);
        // The model carries no ShuffleLeft. Its playable lookup maps it to Stand.
        model.animations.playable_animation_lookup = vec![
            benilla_formats::PlayableAnim {
                resolved_id: 0,
                dir_flags: 0
            };
            12
        ];
        let mut turn = Turn::from_idle(&model.animations.clips[0]);
        let mut rng = AnimRng::default();
        turn.step(&model, arm(11, 1, true, 0), 1., &mut rng);
        let s = turn.samples(1.);
        assert_eq!(s.material(), (0, 1.));
        assert_eq!(s.primary.node, (0, true));
        assert_eq!(s.primary.seek, 0.);
        assert_eq!(s.primary.weight, 0.);
        // Before half the new arm preserves the original secondary; at half it
        // copies the primary, leaving the opposite track free for the next arm.
        turn.step(&model, arm(0, 2, true, 0), 1.125, &mut rng);
        assert_eq!(turn.samples(1.125).material(), (0, 1.125));
        turn.step(&model, arm(0, 3, true, 0), 1.25, &mut rng);
        let s = turn.samples(1.25);
        assert_eq!(s.primary.node, (0, false));
        assert_eq!(s.secondary.unwrap().node, (0, true));
        assert_eq!(s.material(), (0, 0.125));
        let s = turn.samples(1.375);
        assert_eq!(s.secondary.unwrap().weight, 0.84375);
        assert_eq!(s.primary.weight, 0.15625);
        assert_eq!(s.material(), (0, 0.25));
        turn.step(&model, arm(0, 4, false, 750), 1.375, &mut rng);
        let s = turn.samples(1.375);
        assert!(s.secondary.is_none());
        assert_eq!(s.material(), (0, 0.75));
    }

    #[test]
    fn windows_count_rolled_replays_and_report_each_matching_serial_once() {
        let mut head = clip(0, 0, 0.5);
        head.frequency = 0;
        head.variation_next = Some(2);
        let mut variant = clip(0, 2, 0.5);
        variant.duration = 0.5;
        variant.replay = (2, 2);
        let model = model(vec![head, clip(0, 1, 2.), variant]);
        let mut turn = Turn::from_idle(&model.animations.clips[0]);
        let mut rng = AnimRng::default();
        let first = arm(0, 1, false, 250);
        assert_eq!(turn.step(&model, first, 3., &mut rng), None);
        assert_eq!(turn.samples(3.).material(), (2, 0.25));
        assert_eq!(turn.step(&model, first, 3.749, &mut rng), None);
        assert_eq!(turn.step(&model, first, 3.75, &mut rng), Some(1));
        assert_eq!(turn.step(&model, first, 4., &mut rng), None);
        turn.step(&model, arm(0, 2, true, 0), 4., &mut rng);
        assert!(
            turn.fade.is_none(),
            "completed same sequence rearms its primary alone"
        );
        assert_eq!(turn.samples(4.).material(), (2, 0.));
        let missing = arm(123, 3, false, 0);
        assert_eq!(turn.step(&model, missing, 4.2, &mut rng), None);
        assert_eq!(
            turn.step(&model, missing, 10., &mut rng),
            None,
            "an unresolved arm owes no end"
        );
    }
}
