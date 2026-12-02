//! Thin Myth action backend for the pinned creature driver. Gameplay
//! supplies facts; immutable clips and their actual mixer clocks supply poses.
use anyhow::{ensure, Context, Result};
use menilla_assets::{source_creature_animation as source, DecodedModel};
use myth::animation::PlaybackPolicy;
use myth::prelude::*;
use source::backend::{ActiveAnimation, AnimationPlayer, AnimationTransitions, RepeatAnimation};
use std::collections::BTreeMap;

pub struct CreatureFrame {
    pub entity: u64,
    pub movement: source::MovementState,
    pub model_scale: f32,
    pub walk_speed: f32,
    pub dead: bool,
    pub engaged: bool,
    pub looting: bool,
    pub wielded: source::Wielded,
    pub cast_hold: Option<u16>,
    /// A real accepted core melee result, never proximity/timer inference.
    pub melee_tick: Option<u64>,
    /// Uncorrelated real melee fact (summons have no audio attack identity).
    pub melee_request: bool,
    /// An explicit gameplay cast-start request, if this unit has one.
    pub cast_request: Option<u16>,
    pub dt: f32,
}

pub struct AcceptedMelee {
    pub tick: u64,
    /// Canonical source clip for NativeAttackEvents::bind_clip.
    pub clip: String,
    /// Real mixer action key; masked twins have an independent key/clock.
    pub action: String,
    pub sequence: usize,
}

pub struct CreatureUpdate {
    pub hand_grip: [bool; 2],
    /// Source transaction's live pose lanes, including outgoing fades and wounds.
    pub pose_nodes: Vec<usize>,
    pub base_clip: Option<String>,
    pub upper_clip: Option<String>,
    pub accepted_melee: Option<AcceptedMelee>,
    pub accepted_one_shot: Option<AcceptedOneShot>,
    pub live_one_shot: Option<String>,
    /// Resolved newest base variation followed by the live upper action. These
    /// are the source scanner lanes, independent of one-shot ownership.
    pub event_tracks: Vec<OwnedEventTrack>,
}

#[derive(Clone, Debug)]
pub struct OwnedEventTrack {
    pub action: String,
    pub clip: String,
    pub overlay: bool,
}

pub struct AcceptedOneShot {
    pub clip: String,
    pub action: String,
    pub sequence: usize,
}

pub struct EventTrack<'a> {
    pub action: &'a str,
    pub clip: &'a str,
    pub overlay: bool,
}

pub struct SourceCreatureAnimation {
    root: NodeHandle,
    prepared: source::PreparedAnimations,
    driver: source::AnimDriver,
    player: AnimationPlayer,
    transitions: AnimationTransitions,
    actions: BTreeMap<usize, String>,
    deferred_melee: Option<u64>,
    pending_melee_wound: Option<source::WoundRequest>,
    pending_spell_wound: Option<source::WoundRequest>,
    aura_rate: Option<f32>,
    aura_was_frozen: bool,
    pending_kit_requests: Vec<source::Request>,
    animation_start_serial: u64,
    sheath: Option<source::SheathInput>,
    sheath_animations: source::SheathAnimations,
    equipment: Option<super::source_equipment::EquipmentHandle>,
}

impl SourceCreatureAnimation {
    pub fn set_mounted_rider(&mut self, mounted: bool) {
        self.driver.set_mounted_rider(mounted);
    }

    pub fn set_mount_body(&mut self) {
        self.driver.set_mount_body();
    }

    pub fn set_sheath(&mut self, input: Option<source::SheathInput>) {
        self.sheath = input;
    }
    pub fn refresh_equipment(&mut self, scene: &Scene) {
        self.equipment = super::source_equipment::binding(scene, self.root);
    }
    pub fn seat_equipment(&self, scene: &mut Scene, descriptor: u8, w: &source::Wielded) {
        if let Some(equipment) = &self.equipment {
            if let Some(input) = &self.sheath {
                let mut unit = input.unit.borrow_mut();
                equipment.restore_disarm_placement(unit.disarm);
                equipment.set_sheath(
                    scene,
                    unit.committed.cur.unwrap_or(descriptor),
                    unit.visual,
                    w,
                );
                unit.disarm = equipment.disarm_placement();
            } else {
                equipment.set_sheath(scene, descriptor, None, w);
            }
        }
    }
    pub fn set_source_time(&mut self, now: f32) {
        self.driver.set_source_time(now);
    }
    pub fn take_death_stamp(&mut self) -> Option<f32> {
        self.driver.take_death_stamp()
    }
    /// A real source packet/kit request. Preserve hit-info (offhand and the
    /// animation-suppress bit included); the shared driver owns clip selection.
    pub fn queue_request(&mut self, request: source::Request) {
        match request {
            source::Request::Wound(wound) => self.queue_wound(wound),
            request => self.pending_kit_requests.push(request),
        }
    }
    /// Real source base/upper arm edges. Independent wound tracks, retiming,
    /// weight changes and ordinary pose sampling do not invalidate proc trails.
    pub fn animation_start_serial(&self) -> u64 {
        self.animation_start_serial
    }
    /// Already-resolved source kit intent; no spell lookup or substitute clip.
    pub fn queue_kit_intent(&mut self, intent: menilla_assets::spell_visual::AnimationIntent) {
        use menilla_assets::spell_visual::AnimationIntent;
        match intent {
            AnimationIntent::Play(anim_id) => {
                self.pending_kit_requests.push(source::Request::Emote {
                    anim_id,
                    via_player: false,
                })
            }
            AnimationIntent::Wound => self.queue_wound(source::WoundRequest {
                edge: source::WoundEdge::Spell,
                no_wound_anim: false,
                proc11_rate_node: self.aura_rate.is_some(),
            }),
            AnimationIntent::Recompute(anim_id) => self.driver.queue_state_recompute(anim_id),
        }
    }
    pub fn set_aura_state(&mut self, pin: Option<u16>, rate: Option<f32>, recompute: Option<u16>) {
        self.driver.set_aura_state(pin, recompute);
        self.aura_rate = rate;
    }

    /// Missile release polls after Myth advances animation. Read the same real
    /// actions into a temporary source player; do not advance or mutate clocks.
    pub fn oneshot_is_live(&self, scene: &Scene) -> bool {
        let Some(mixer) = scene.animation_mixers.get(self.root) else {
            return false;
        };
        let mut player = self.player.clone();
        for (&node, active) in &mut player.active {
            let Some(action) = self
                .actions
                .get(&node)
                .and_then(|name| mixer.get_action(name))
            else {
                active.finished = true;
                continue;
            };
            active.elapsed = action.time;
            active.finished = action.is_finished();
            active.completed = action.completed_crossings();
        }
        source::oneshot_is_live(
            &self.driver,
            &player,
            &self.transitions,
            &self.prepared.animations,
            self.prepared.catalog.as_ref(),
        )
    }
    /// Source driver consumes impact edges by victim, with last melee followed
    /// by last spell. Queue before sync; this is presentation only and never
    /// changes damage, attack timing or the core RNG.
    pub fn queue_wound(&mut self, request: source::WoundRequest) {
        match request.edge {
            source::WoundEdge::Melee(_) => self.pending_melee_wound = Some(request),
            source::WoundEdge::Spell => self.pending_spell_wound = Some(request),
        }
    }
    /// Source fire_anim_events scans the newest variation of the resolved base
    /// and the live overlay, not all cross-fading or heaviest-weight actions.
    pub fn event_tracks<'a>(&'a self, scene: &Scene) -> Vec<EventTrack<'a>> {
        let Some(mixer) = scene.animation_mixers.get(self.root) else {
            return vec![];
        };
        let mut tracks = vec![];
        if let Some(id) = self.driver.active_anim().and_then(|id| {
            source::find_resolved(
                &self.prepared.animations,
                id,
                self.prepared.catalog.as_ref(),
            )
            .map(|c| c.anim_id)
        }) {
            if let Some(clip) = self
                .prepared
                .animations
                .clips
                .iter()
                .filter(|c| c.anim_id == id)
                .filter_map(|c| {
                    self.actions.get(&c.node).and_then(|name| {
                        mixer
                            .get_action(name)
                            .filter(|a| a.enabled)
                            .map(|a| (c, a.time))
                    })
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(c, _)| c)
            {
                tracks.push(EventTrack {
                    action: &self.actions[&clip.node],
                    clip: &clip.clip_name,
                    overlay: false,
                });
            }
        }
        if let Some(node) = self.driver.upper_node() {
            if let Some(clip) = self
                .prepared
                .animations
                .clips
                .iter()
                .find(|c| c.upper_node == Some(node))
            {
                tracks.push(EventTrack {
                    action: &self.actions[&node],
                    clip: &clip.clip_name,
                    overlay: true,
                });
            }
        }
        tracks
    }
    pub fn active_anim(&self) -> Option<u16> {
        self.driver.active_anim()
    }

    pub fn attach(scene: &mut Scene, root: NodeHandle, model: &DecodedModel) -> Result<Self> {
        ensure!(
            model.metadata["source_skeleton"]["hierarchy_preserved"].as_bool() == Some(true),
            "source creature animation needs source local hierarchical bones"
        );
        let skeleton = model.metadata["source_skeleton"]["bones"]
            .as_array()
            .context("source skeleton missing")?;
        let upper = model.metadata["source_skeleton"]["upper_body_root"]
            .as_u64()
            .map(|v| v as usize);
        let mut mask = vec![false; skeleton.len()];
        if let Some(upper) = upper {
            ensure!(upper < mask.len(), "source upper bone outside skeleton");
            for (index, bit) in mask.iter_mut().enumerate() {
                let mut cursor = Some(index);
                while let Some(bone) = cursor {
                    if bone == upper {
                        *bit = true;
                        break;
                    }
                    let parent = skeleton[bone]["parent"]
                        .as_i64()
                        .context("source bone parent missing")?;
                    if parent < 0 {
                        break;
                    }
                    ensure!((parent as usize) < bone, "non-topological source skeleton");
                    cursor = Some(parent as usize);
                }
            }
        }
        let prepared = source::PreparedAnimations::from_metadata(&model.metadata, upper.is_some())?;
        let sheath_animations = source::SheathAnimations::from_metadata(&model.metadata);
        let arm_masks = sheath_animations.arms.map(|roots| {
            roots.map(|root| {
                (0..skeleton.len())
                    .map(|index| {
                        let mut cursor = Some(index);
                        while let Some(bone) = cursor {
                            if bone == root {
                                return true;
                            }
                            cursor = skeleton[bone]["parent"]
                                .as_i64()
                                .and_then(|p| usize::try_from(p).ok());
                        }
                        false
                    })
                    .collect::<Vec<_>>()
            })
        });
        let mixer = scene
            .animation_mixers
            .get_mut(root)
            .context("creature mixer missing")?;
        let mut actions = BTreeMap::new();
        for clip in &prepared.animations.clips {
            if clip.clip_name.is_empty() {
                continue;
            }
            let action = mixer
                .get_action(&clip.clip_name)
                .with_context(|| format!("published source clip {} missing", clip.clip_name))?;
            let data = action.clip().clone();
            let bindings = action.clip_binding.clone();
            actions.insert(clip.node, clip.clip_name.clone());
            if matches!(clip.anim_id, 89 | 90) {
                if let Some(masks) = &arm_masks {
                    for (arm, mask) in masks.iter().enumerate() {
                        let name = format!("source_sheath_{arm}_seq_{}", clip.seq_index);
                        let mut twin = AnimationAction::new(data.clone());
                        twin.clip_binding.bindings = bindings
                            .bindings
                            .iter()
                            .filter(|binding| {
                                mixer.rig().bone_paths[binding.bone_index]
                                    .last()
                                    .and_then(|name| name.strip_prefix("m2_bone_"))
                                    .and_then(|id| id.parse::<usize>().ok())
                                    .and_then(|index| mask.get(index))
                                    .copied()
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .collect();
                        mixer.add_action_named(name.clone(), twin);
                        actions.insert(source::sheath_arm_node(clip.seq_index, arm), name);
                    }
                }
            }
            if let Some(node) = clip.upper_node {
                let name = format!("source_upper_seq_{}", clip.seq_index);
                let mut twin = AnimationAction::new(data);
                // A second action shares the Arc of all keyframe tracks. Only
                // its small track-to-bone binding list is masked.
                twin.clip_binding.bindings = bindings
                    .bindings
                    .into_iter()
                    .filter(|binding| {
                        mixer.rig().bone_paths[binding.bone_index]
                            .last()
                            .and_then(|name| name.strip_prefix("m2_bone_"))
                            .and_then(|id| id.parse::<usize>().ok())
                            .and_then(|index| mask.get(index))
                            .copied()
                            .unwrap_or(false)
                    })
                    .collect();
                mixer.add_action_named(name.clone(), twin);
                actions.insert(node, name);
            }
        }
        for name in actions.values() {
            mixer
                .action(name)
                .context("source action disappeared")?
                .set_playback_policy(PlaybackPolicy::FrameCrossings);
        }
        mixer.stop_all();
        let equipment = super::source_equipment::binding(scene, root);
        if let Some(equipment) = &equipment {
            equipment.set_sheath(
                scene,
                model.metadata["appearance"]["sheath"].as_u64().unwrap_or(0) as u8,
                None,
                &Default::default(),
            );
        }
        Ok(Self {
            root,
            prepared,
            driver: Default::default(),
            player: Default::default(),
            transitions: Default::default(),
            actions,
            deferred_melee: None,
            pending_melee_wound: None,
            pending_spell_wound: None,
            aura_rate: None,
            aura_was_frozen: false,
            pending_kit_requests: Vec::new(),
            animation_start_serial: 0,
            sheath: None,
            sheath_animations,
            equipment,
        })
    }

    /// Call once before the ordinary Myth animation update. Each observation is
    /// read from that action, never advanced by a gameplay timer or copied phase.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        frame: CreatureFrame,
        rng: &mut source::AnimRng,
    ) -> Result<CreatureUpdate> {
        let mixer = scene
            .animation_mixers
            .get_mut(self.root)
            .context("creature mixer removed")?;
        self.player.edits.clear();
        for (&node, active) in &mut self.player.active {
            let name = self
                .actions
                .get(&node)
                .context("active source sequence has no published track")?;
            let action = mixer.get_action(name).context("source action removed")?;
            *active = ActiveAnimation {
                elapsed: action.time,
                rate: action.time_scale,
                weight: action.weight,
                completed: action.completed_crossings(),
                finished: action.is_finished(),
                repeat: match action.loop_mode {
                    LoopMode::Loop => action
                        .loop_limit()
                        .map_or(RepeatAnimation::Forever, RepeatAnimation::Count),
                    _ => RepeatAnimation::Never,
                },
                replayed: false,
                sought: false,
                paused: action.paused,
            };
        }
        let mut requests = Vec::new();
        if frame.melee_request || frame.melee_tick.is_some() {
            self.deferred_melee = frame.melee_tick;
            requests.push(source::Request::Swing { hit_info: 0 });
        }
        if let Some(anim_id) = frame.cast_request {
            self.deferred_melee = None;
            requests.push(source::Request::Emote {
                anim_id,
                via_player: false,
            });
        }
        if frame.dead {
            self.deferred_melee = None;
            self.pending_kit_requests.clear();
        }
        requests.append(&mut self.pending_kit_requests);
        requests.extend(
            [
                self.pending_melee_wound.take(),
                self.pending_spell_wound.take(),
            ]
            .into_iter()
            .flatten()
            .map(|mut request| {
                request.proc11_rate_node |= self.aura_rate.is_some();
                source::Request::Wound(request)
            }),
        );
        let hold = frame.cast_hold.map(|anim_id| source::CastHold { anim_id });
        let played = source::run_ground_frame_with_sheath(
            source::Frame {
                entity: frame.entity,
                movement: frame.movement,
                model_scale: frame.model_scale,
                walk_speed: frame.walk_speed,
                dead: frame.dead,
                engaged: frame.engaged,
                looting: frame.looting,
                cast_hold: hold.as_ref(),
                wielded: Some(&frame.wielded),
                requests: &requests,
                dt: frame.dt,
            },
            &mut self.driver,
            &mut self.transitions,
            &mut self.player,
            &self.prepared.animations,
            self.prepared.catalog.as_ref(),
            rng,
            self.sheath
                .as_ref()
                .map(|input| (input, &self.sheath_animations)),
        )?;
        self.transitions.advance_weights(&mut self.player, frame.dt);
        if [self.transitions.main, self.driver.upper_node()]
            .into_iter()
            .flatten()
            .any(|node| {
                self.player
                    .animation(node)
                    .is_some_and(|active| active.replayed)
            })
        {
            self.animation_start_serial = self.animation_start_serial.wrapping_add(1);
        }
        // Validate the entire transaction before changing any real action. A
        // future unsupported emote is diagnosed, never substituted by a fake idle.
        for &node in self.player.active.keys() {
            ensure!(
                self.actions.contains_key(&node),
                "source sequence node {node} was selected but has no cold-published track"
            );
        }
        let accepted_one_shot = played.and_then(|id| {
            let resolved = source::find_resolved(
                &self.prepared.animations,
                id,
                self.prepared.catalog.as_ref(),
            )?
            .anim_id;
            let clip = self.prepared.animations.clips.iter().find(|clip| {
                clip.anim_id == resolved
                    && [Some(clip.node), clip.upper_node]
                        .into_iter()
                        .flatten()
                        .any(|node| self.player.animation(node).is_some_and(|a| a.replayed))
            })?;
            let node = clip
                .upper_node
                .filter(|node| self.player.animation(*node).is_some_and(|a| a.replayed))
                .unwrap_or(clip.node);
            Some(AcceptedOneShot {
                clip: clip.clip_name.clone(),
                action: self.actions[&node].clone(),
                sequence: clip.seq_index,
            })
        });
        let accepted_melee = played
            .filter(|id| source::select::is_combat_anim(*id))
            .and(accepted_one_shot.as_ref())
            .and_then(|shot| {
                Some(AcceptedMelee {
                    tick: self.deferred_melee.take()?,
                    clip: shot.clip.clone(),
                    action: shot.action.clone(),
                    sequence: shot.sequence,
                })
            });
        for edit in &self.player.edits {
            if let source::backend::Edit::Stop { node } = edit {
                if let Some(name) = self.actions.get(node) {
                    mixer.stop(name);
                }
            }
        }
        for (&node, active) in &self.player.active {
            let name = &self.actions[&node];
            let (mode, limit) = match active.repeat {
                RepeatAnimation::Never => (LoopMode::Once, None),
                RepeatAnimation::Forever => (LoopMode::Loop, None),
                RepeatAnimation::Count(count) => (LoopMode::Loop, Some(count)),
            };
            let before = mixer.get_action(name).context("source action missing")?;
            let change_mode = before.loop_mode != mode;
            let mut action = mixer.action(name).unwrap();
            if active.replayed {
                action = action.play();
            }
            if change_mode {
                action = action.set_loop_mode(mode);
            }
            action = action
                .set_loop_limit(limit)
                .set_time_scale(active.rate)
                .set_weight(active.weight);
            if active.sought {
                action = action.set_time(active.elapsed);
            }
            if active.paused {
                action.pause();
            } else if !active.finished {
                action.resume();
            }
        }
        // Source apply_aura_anim_rate follows the driver. Pause newly armed
        // actions too; do not pause equipment/FX players or global sequences.
        let frozen = self.aura_rate == Some(0.0);
        if frozen || self.aura_was_frozen {
            for name in self.actions.values() {
                if let Some(action) = mixer.action(name) {
                    if frozen {
                        action.pause();
                    } else {
                        action.resume();
                    }
                }
            }
        }
        self.aura_was_frozen = frozen;
        if let Some(input) = &self.sheath {
            self.seat_equipment(scene, input.descriptor, &frame.wielded);
        }
        let clip_name = |node| {
            self.prepared
                .animations
                .clips
                .iter()
                .find(|clip| clip.node == node || clip.upper_node == Some(node))
                .map(|clip| clip.clip_name.clone())
        };
        let event_tracks = self
            .event_tracks(scene)
            .into_iter()
            .map(|track| OwnedEventTrack {
                action: track.action.to_owned(),
                clip: track.clip.to_owned(),
                overlay: track.overlay,
            })
            .collect();
        Ok(CreatureUpdate {
            hand_grip: self
                .equipment
                .as_ref()
                .map_or([false; 2], |equipment| equipment.hand_grip()),
            pose_nodes: self
                .player
                .active
                .iter()
                .filter(|(_, active)| active.weight > 0.)
                .map(|(&node, _)| node)
                .collect(),
            base_clip: self.transitions.main.and_then(clip_name),
            upper_clip: self.driver.upper_node().and_then(clip_name),
            accepted_melee,
            accepted_one_shot,
            live_one_shot: self
                .driver
                .one_shot_node(self.transitions.main)
                .and_then(|node| self.actions.get(&node).cloned()),
            event_tracks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actual_myth_clock_and_markers_match_independently_executed_bevy() {
        use myth::animation::{sample_frame_crossing_events, AnimationEvent, EventContext};
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../menilla-assets/tests/fixtures/creature_animation/clock-reference.json"
        ))
        .unwrap();
        let cases = data["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 85);
        for (case_index, case) in cases.iter().enumerate() {
            let duration = case["duration"].as_f64().unwrap() as f32;
            let events = [
                0.,
                duration * 0.25,
                duration * 0.5,
                duration * 0.5,
                duration * 0.75,
                duration,
            ]
            .into_iter()
            .map(|time| AnimationEvent::new(time, "source"))
            .collect::<Vec<_>>();
            let mut action = AnimationAction::new(Arc::new(AnimationClip {
                name: "source-clock".into(),
                duration,
                tracks: vec![],
                events,
            }));
            action.set_playback_policy(PlaybackPolicy::FrameCrossings);
            action.time_scale = case["speed"].as_f64().unwrap() as f32;
            let repeat = case["repeat"].as_i64().unwrap();
            action.loop_mode = if repeat == 0 {
                LoopMode::Once
            } else {
                LoopMode::Loop
            };
            action.set_loop_limit(match repeat {
                -1 | 0 => None,
                -2 => Some(0),
                n => Some(n as u32),
            });
            for (step_index, (step, expected)) in case["steps"]
                .as_array()
                .unwrap()
                .iter()
                .zip(case["expected"].as_array().unwrap())
                .enumerate()
            {
                if let Some(seek) = step["seek"].as_f64() {
                    action.time = seek as f32;
                }
                if step["replay"].as_bool() == Some(true) {
                    action.reset();
                }
                action.update(step["dt"].as_f64().unwrap() as f32);
                let update = action.frame_crossing_step().unwrap();
                let actual = [
                    action.time.to_bits(),
                    action.completed_crossings(),
                    action.is_finished() as u32,
                    update.just_completed as u32,
                ];
                let expected_clock = expected["clock"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|n| n.as_u64().unwrap() as u32)
                    .collect::<Vec<_>>();
                assert_eq!(
                    actual.as_slice(),
                    expected_clock,
                    "case {case_index} step {step_index}"
                );
                let mut fired = vec![];
                sample_frame_crossing_events(
                    &action.clip().events,
                    "source-clock",
                    update,
                    EventContext::default(),
                    &mut fired,
                );
                let indices = fired.iter().map(|e| e.event_index).collect::<Vec<_>>();
                let expected_events = expected["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|n| n.as_u64().unwrap() as usize)
                    .collect::<Vec<_>>();
                assert_eq!(
                    indices, expected_events,
                    "event case {case_index} step {step_index}"
                );
            }
        }
    }
    use benilla_formats::{BoneKeys, ModelAnimation, Skeleton, SkeletonBone};
    use menilla_assets::{DecodedBone, DecodedClip};
    use myth::assets::SceneExt;
    use serde_json::json;
    use std::sync::Arc;
    fn fixture() -> (Scene, NodeHandle, DecodedModel) {
        const ANIMATION_IDS: [u16; 11] = [0, 4, 5, 16, 8, 9, 10, 117, 52, 53, 50];
        let mut model = DecodedModel::static_mesh(
            "driver",
            vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            vec![[0., 0., 1.]; 3],
            vec![[0., 0.]; 3],
            vec![0, 1, 2],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        model.bones = (0..2)
            .map(|i| DecodedBone {
                name: format!("m2_bone_{i}"),
                parent: if i == 1 { Some(0) } else { None },
                translation: Vec3::ZERO,
                inverse_bind: Mat4::IDENTITY,
                billboard: None,
                parent_arm: None,
            })
            .collect();
        model.meshes[0].joints = vec![[0, 0, 0, 0]; 3];
        model.meshes[0].weights = vec![[1., 0., 0., 0.]; 3];
        model.clips = ANIMATION_IDS
            .into_iter()
            .map(|id| DecodedClip {
                name: format!("anim{id}"),
                times: vec![0., 1.],
                bones: vec![],
                events: vec![],
            })
            .collect();
        // The fixture supplies authored source curves to the same publisher
        // used by real models. WoW +Z maps to the original Myth +Y endpoints.
        let skeleton = Skeleton {
            bones: (0..2)
                .map(|i| SkeletonBone {
                    parent: if i == 0 { -1 } else { 0 },
                    pivot: [0.; 3],
                    key_bone: if i == 1 { 4 } else { -1 },
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
        };
        let animations: Vec<_> = ANIMATION_IDS
            .into_iter()
            .enumerate()
            .map(|(sequence, id)| ModelAnimation {
                anim_id: id,
                seq_index: sequence,
                start_ms: 0,
                end_ms: 1000,
                duration: 1.,
                // Authored attacks/releases are finite; 52 is the held loop.
                // A moving, hold-less loop is reaped by the source fade phase.
                looping: !matches!(id, 16 | 117 | 53),
                move_speed: 7.,
                blend_time: 0.2,
                bounds_center: [0.; 3],
                bounds_radius: 1.,
                bounds_min: [-1.; 3],
                bounds_max: [1.; 3],
                frequency: 32768,
                variation_next: None,
                min_replay: 2,
                max_replay: 2,
                bones: (0..2)
                    .map(|bone| BoneKeys {
                        bone,
                        translation: vec![(0., [0.; 3]), (1., [0., 0., 1.])],
                        rotation: vec![(0., [0., 0., 0., 1.]), (1., [0., 0., 0., 1.])],
                        scale: vec![(0., [1.; 3]), (1., [1.; 3])],
                    })
                    .collect(),
                events: vec![],
            })
            .collect();
        menilla_assets::set_model_source_rig(
            &mut model,
            menilla_assets::ModelRig {
                skeleton: &skeleton,
                globals: &[],
                animations: animations
                    .iter()
                    .map(|clip| (format!("anim{}", clip.anim_id), clip))
                    .collect(),
            },
        )
        .unwrap();
        model.metadata["source_skeleton"] = json!({"hierarchy_preserved":true,"upper_body_root":1,"bones":[{"index":0,"parent":-1},{"index":1,"parent":0}]});
        model.metadata["source_animation_selection"] = json!({"version":1,"status":"ready","playable_animation_lookup":[],"catalog_available":false,"catalog_error":null,"sequences":(ANIMATION_IDS.iter().enumerate().map(|(index,id)|json!({"animation_id":id,"sequence_index":index,"duration":1.,"looping":!matches!(*id,16|117|53),"move_speed":7.,"blend_time":0.2,"frequency":32768,"replay":[2,2],"clip_name":format!("anim{id}")})).collect::<Vec<_>>())});
        let assets = myth::assets::AssetServer::new();
        let handle = menilla_assets::publish_model(&assets, &model).unwrap();
        let prefab = assets.prefabs.get(handle).unwrap();
        let mut scene = Scene::new();
        let root = scene.instantiate(&prefab);
        (scene, root, model)
    }
    fn frame(tick: Option<u64>) -> CreatureFrame {
        CreatureFrame {
            entity: 1,
            movement: source::MovementState {
                flags: source::move_flags::FORWARD,
                speed: 7.,
                ..Default::default()
            },
            model_scale: 1.,
            walk_speed: 2.5,
            dead: false,
            engaged: true,
            looting: false,
            wielded: Default::default(),
            cast_hold: None,
            melee_tick: tick,
            melee_request: tick.is_some(),
            cast_request: None,
            dt: 0.1,
        }
    }
    #[test]
    fn real_myth_actions_share_tracks_but_keep_leg_and_attack_clocks() {
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut rng = source::AnimRng::default();
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        scene.update(&Default::default(), 0.3);
        let update = driver.sync(&mut scene, frame(Some(17)), &mut rng).unwrap();
        let accepted = update.accepted_melee.unwrap();
        assert_eq!(accepted.tick, 17);
        assert_eq!(accepted.clip, "anim16");
        assert_eq!(accepted.action, "source_upper_seq_3");
        let mixer = scene.animation_mixers.get(root).unwrap();
        let full = mixer.get_action("anim16").unwrap();
        let upper = mixer.get_action(&accepted.action).unwrap();
        assert!(Arc::ptr_eq(full.clip(), upper.clip()));
        assert!(upper.clip_binding.bindings.len() < full.clip_binding.bindings.len());
        assert_eq!(upper.loop_limit(), Some(2));
        let leg = mixer.get_action("anim5").unwrap().time;
        scene.update(&Default::default(), 0.2);
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        let mixer = scene.animation_mixers.get(root).unwrap();
        assert!((mixer.get_action("anim5").unwrap().time - (leg + 0.2)).abs() < 1e-6);
        assert!((mixer.get_action(&accepted.action).unwrap().time - 0.2).abs() < 1e-6);
    }

    #[test]
    fn actual_loot_fact_arms_kneel_over_cast_hold_and_movement_releases_it() {
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut rng = source::AnimRng::default();
        let mut looting = frame(None);
        looting.movement = source::MovementState {
            stand_state: 8,
            ..Default::default()
        };
        looting.looting = true;
        looting.cast_hold = Some(52);
        let update = driver.sync(&mut scene, looting, &mut rng).unwrap();
        assert_eq!(update.base_clip.as_deref(), Some("anim50"));
        scene.update(&Default::default(), 0.2);
        let mut moving = frame(None);
        moving.looting = true;
        let update = driver.sync(&mut scene, moving, &mut rng).unwrap();
        assert_eq!(
            update.base_clip.as_deref(),
            Some("anim5"),
            "locomotion outranks the raw latch"
        );
        let mut ended = frame(None);
        ended.movement = Default::default();
        let update = driver.sync(&mut scene, ended, &mut rng).unwrap();
        assert_ne!(update.base_clip.as_deref(), Some("anim50"));
    }

    #[test]
    fn packet_requests_keep_hit_info_and_real_cast_hold_release_actions() {
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut rng = source::AnimRng::default();
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        driver.queue_request(source::Request::Swing { hit_info: 0x10000 });
        let suppressed = driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert!(
            suppressed.accepted_one_shot.is_none(),
            "source suppress bit is not erased at the backend"
        );
        driver.queue_request(source::Request::Swing { hit_info: 4 });
        let offhand = driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert_eq!(offhand.accepted_one_shot.unwrap().clip, "anim117");

        // A separate real mixer starts a cast hold without a fabricated end time.
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut held = frame(None);
        held.cast_hold = Some(52);
        let update = driver.sync(&mut scene, held, &mut rng).unwrap();
        assert_eq!(update.upper_clip.as_deref(), Some("anim52"));
        let hold_action = update
            .event_tracks
            .iter()
            .find(|track| track.clip == "anim52")
            .unwrap()
            .action
            .clone();
        scene.update(&Default::default(), 0.2);
        let mut held = frame(None);
        held.cast_hold = Some(52);
        driver.sync(&mut scene, held, &mut rng).unwrap();
        let mixer = scene.animation_mixers.get(root).unwrap();
        assert!((mixer.get_action(&hold_action).unwrap().time - 0.2).abs() < 1e-6);
        driver.queue_request(source::Request::Emote {
            anim_id: 53,
            via_player: false,
        });
        let released = driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert_eq!(released.accepted_one_shot.unwrap().clip, "anim53");
    }

    #[test]
    fn real_myth_wound_uses_mixer_clock_preserves_cast_and_never_fires_primary_events() {
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut rng = source::AnimRng::default();
        driver.sync(&mut scene, frame(Some(17)), &mut rng).unwrap();
        scene.update(&Default::default(), 0.2);
        let queue = |driver: &mut SourceCreatureAnimation, edge| {
            driver.queue_wound(source::WoundRequest {
                edge,
                no_wound_anim: false,
                proc11_rate_node: false,
            })
        };
        // A spell wins over the melee lane even if it is queued first.
        queue(&mut driver, source::WoundEdge::Spell);
        queue(&mut driver, source::WoundEdge::Melee(0x82));
        let update = driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert!(update.accepted_one_shot.is_none());
        assert!(update.accepted_melee.is_none());
        let wound = "source_upper_seq_5";
        let mixer = scene.animation_mixers.get(root).unwrap();
        let cast_before = mixer.get_action("source_upper_seq_3").unwrap().time;
        let legs_before = mixer.get_action("anim5").unwrap().time;
        let action = mixer.get_action(wound).unwrap();
        assert_eq!(
            action.loop_mode,
            LoopMode::Once,
            "source wound is one span even for a looping clip"
        );
        assert_eq!(action.weight, 27.);
        assert_eq!(action.time, 0.);
        assert!(driver
            .event_tracks(&scene)
            .iter()
            .all(|track| track.action != wound));
        scene.update(&Default::default(), 0.5);
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        let mixer = scene.animation_mixers.get(root).unwrap();
        assert!((mixer.get_action(wound).unwrap().weight - 5.4).abs() < 1e-5);
        assert!(
            (mixer.get_action("source_upper_seq_3").unwrap().time - cast_before - 0.5).abs() < 1e-6
        );
        assert!((mixer.get_action("anim5").unwrap().time - legs_before - 0.5).abs() < 1e-6);
        // No scene-clock advance: rendering again cannot age the secondary.
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert_eq!(
            scene
                .animation_mixers
                .get(root)
                .unwrap()
                .get_action(wound)
                .unwrap()
                .time,
            0.5
        );
        scene.update(&Default::default(), 0.6);
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        assert!(
            !scene
                .animation_mixers
                .get(root)
                .unwrap()
                .get_action(wound)
                .unwrap()
                .enabled
        );
    }
    #[test]
    fn source_aura_freeze_holds_real_action_clocks_and_thaws_without_rate_loss() {
        let (mut scene, root, model) = fixture();
        let mut driver = SourceCreatureAnimation::attach(&mut scene, root, &model).unwrap();
        let mut rng = source::AnimRng::default();
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        scene.update(&Default::default(), 0.2);
        let before = scene
            .animation_mixers
            .get(root)
            .unwrap()
            .get_action("anim5")
            .unwrap()
            .time;
        driver.set_aura_state(None, Some(0.), None);
        let shot = driver
            .sync(&mut scene, frame(Some(23)), &mut rng)
            .unwrap()
            .accepted_melee
            .unwrap();
        let mixer = scene.animation_mixers.get(root).unwrap();
        assert!(mixer.get_action("anim5").unwrap().paused);
        assert!(
            mixer.get_action(&shot.action).unwrap().paused,
            "a newly armed upper cast also freezes"
        );
        scene.update(&Default::default(), 0.4);
        assert_eq!(
            scene
                .animation_mixers
                .get(root)
                .unwrap()
                .get_action("anim5")
                .unwrap()
                .time,
            before
        );
        driver.set_aura_state(None, None, None);
        driver.sync(&mut scene, frame(None), &mut rng).unwrap();
        scene.update(&Default::default(), 0.1);
        let mixer = scene.animation_mixers.get(root).unwrap();
        assert!((mixer.get_action("anim5").unwrap().time - before - 0.1).abs() < 1e-6);
        assert!((mixer.get_action(&shot.action).unwrap().time - 0.1).abs() < 1e-6);
        assert_eq!(mixer.get_action("anim5").unwrap().time_scale, 1.0);
    }
}
