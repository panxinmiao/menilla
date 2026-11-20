//! Raw source pose evaluation over the same actual Myth actions used by the
//! pinned creature state machine. No parallel cast or landing timer.
use super::*;
use crate::runtime::source_creature_animation::{CreatureUpdate, OwnedEventTrack};

struct Binding {
    action: String,
    sequence: usize,
    masked: bool,
    mask: Option<Vec<bool>>,
}
pub(super) struct SourceState {
    hand_grip: [bool; 2],
    grip_poses: [Vec<(u16, [f32; 4])>; 2],
    bindings: BTreeMap<usize, Binding>,
    pose_nodes: Vec<usize>,
    markers: [NativeAttackEvents; 2],
    event_tracks: Vec<OwnedEventTrack>,
    identities: BTreeMap<String, (String, u64, u64)>,
    action: Option<String>,
    instance: u64,
    accepted: u64,
    requested: u64,
    time: f64,
    anchor: Option<f64>,
    live: bool,
    ended: bool,
    ranged: bool,
    audio: Vec<CastAnimationEvent>,
    sounds: Vec<CastAnimationEvent>,
    vocals: Vec<CastAnimationEvent>,
    footsteps: Vec<CastAnimationEvent>,
    footplants: Vec<CastAnimationEvent>,
    model_shakes: Vec<CastAnimationEvent>,
    model_markers: Vec<CastAnimationEvent>,
    melee_markers: Vec<CastAnimationEvent>,
    missile: Vec<CastAnimationEvent>,
    overlays: Vec<(f32, f32)>,
    event_scans: u64,
    event_markers: u64,
}

impl ActorPoseHandle {
    pub fn enable_source_driver(&self, model: &menilla_assets::DecodedModel) -> Result<()> {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        if state.source_driver.is_some() {
            return Ok(());
        }
        let prepared =
            menilla_assets::source_creature_animation::PreparedAnimations::from_metadata(
                &model.metadata,
                self.source.upper_root.is_some(),
            )?;
        let mut bindings = BTreeMap::new();
        let arms = menilla_assets::source_creature_animation::SheathAnimations::from_metadata(
            &model.metadata,
        )
        .arms;
        for clip in prepared.animations.clips {
            if clip.clip_name.is_empty() {
                continue;
            }
            bindings.insert(
                clip.node,
                Binding {
                    action: clip.clip_name.clone(),
                    sequence: clip.seq_index,
                    masked: false,
                    mask: None,
                },
            );
            if let Some(node) = clip.upper_node {
                bindings.insert(
                    node,
                    Binding {
                        action: format!("source_upper_seq_{}", clip.seq_index),
                        sequence: clip.seq_index,
                        masked: true,
                        mask: None,
                    },
                );
            }
            if matches!(clip.anim_id, 89 | 90) {
                if let Some(roots) = arms {
                    for (arm, root) in roots.into_iter().enumerate() {
                        let mask = (0..self.source.skeleton.bones.len())
                            .map(|index| {
                                let mut cursor = Some(index);
                                while let Some(bone) = cursor {
                                    if bone == root {
                                        return true;
                                    }
                                    cursor =
                                        usize::try_from(self.source.skeleton.bones[bone].parent)
                                            .ok();
                                }
                                false
                            })
                            .collect();
                        bindings.insert(
                            menilla_assets::source_creature_animation::sheath_arm_node(
                                clip.seq_index,
                                arm,
                            ),
                            Binding {
                                action: format!("source_sheath_{arm}_seq_{}", clip.seq_index),
                                sequence: clip.seq_index,
                                masked: true,
                                mask: Some(mask),
                            },
                        );
                    }
                }
            }
        }
        state.source_driver = Some(SourceState {
            hand_grip: [false; 2],
            grip_poses: serde_json::from_value(model.metadata["source_sheath"]["grip"].clone())
                .unwrap_or_default(),
            bindings,
            pose_nodes: Vec::new(),
            markers: std::array::from_fn(|_| NativeAttackEvents::new(model)),
            event_tracks: Vec::new(),
            identities: BTreeMap::new(),
            action: None,
            instance: 0,
            accepted: 0,
            requested: 0,
            time: 0.,
            anchor: None,
            live: false,
            ended: false,
            ranged: self.source.clips.contains_key("ranged"),
            audio: vec![],
            sounds: vec![],
            vocals: vec![],
            footsteps: vec![],
            footplants: vec![],
            model_shakes: vec![],
            model_markers: vec![],
            melee_markers: vec![],
            missile: vec![],
            overlays: vec![],
            event_scans: 0,
            event_markers: 0,
        });
        Ok(())
    }

    /// Source attach seats the global-sequence age without running its later
    /// driver phase. A fresh body has no active animation or marker crossing.
    pub fn seed_source_driver_clock(&self, scene_now: f64, alive: bool) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.alive = alive;
        if let Some(source) = &mut state.source_driver {
            source.anchor.get_or_insert(scene_now);
            source.time = 0.;
        }
    }

    pub fn source_frame(
        &self,
        update: &CreatureUpdate,
        dt: f32,
        scene_now: f64,
        alive: bool,
        requested: bool,
        attack: Option<u64>,
    ) {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        state.frame_dt = dt;
        state.alive = alive;
        let Some(source) = &mut state.source_driver else {
            return;
        };
        source.time = scene_now - *source.anchor.get_or_insert(scene_now);
        source.requested += u64::from(requested);
        source.ended = source.action.is_some() && update.live_one_shot.is_none();
        let previous_action = std::mem::replace(&mut source.action, update.live_one_shot.clone());
        source.event_tracks.clone_from(&update.event_tracks);
        source.pose_nodes.clone_from(&update.pose_nodes);
        source.hand_grip = update.hand_grip;
        if let Some(accepted) = &update.accepted_one_shot {
            source.instance = source.instance.wrapping_add(1);
            source.accepted += 1;
            let identity = (
                accepted.clip.clone(),
                update
                    .accepted_melee
                    .as_ref()
                    .map(|melee| melee.tick)
                    .or(attack)
                    .unwrap_or(0),
                source.instance,
            );
            source.identities.insert(accepted.action.clone(), identity);
        }
        // A live one-shot may transplant to its masked/full twin without being
        // re-armed. Its identity follows the clip, but each lane keeps its own seek.
        if update.accepted_one_shot.is_none() && previous_action != source.action {
            if let Some(identity) =
                previous_action.and_then(|action| source.identities.get(&action).cloned())
            {
                if let Some(track) = source.event_tracks.iter().find(|track| {
                    Some(&track.action) == source.action.as_ref() && track.clip == identity.0
                }) {
                    source.identities.insert(track.action.clone(), identity);
                }
            }
        }
        source.live = alive && source.action.is_some();
        if !alive {
            source.action = None;
            source.audio.clear();
            source.missile.clear();
            state.yaw_gap = 0.;
        }
    }
    pub fn source_release_animation(&self, name: &str) -> Option<u16> {
        self.source.clips.get(name).map(|clip| clip.anim_id)
    }
}

impl SourceState {
    pub(super) fn drain_melee_markers(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.melee_markers)
    }
    pub(super) fn drain_model_markers(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.model_markers)
    }
    pub(super) fn drain_footplants(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.footplants)
    }
    pub(super) fn drain_model_shakes(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.model_shakes)
    }
    pub(super) fn drain_footsteps(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.footsteps)
    }
    pub(super) fn drain_vocals(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.vocals)
    }
    pub(super) fn drain_sounds(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.sounds)
    }
    pub(super) fn drain_audio(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.audio)
    }
    pub(super) fn missile_frame(
        &mut self,
        owner: Option<NodeHandle>,
    ) -> (MissileReleaseFrame, Vec<CastAnimationEvent>) {
        let frame = self.missile_frame_snapshot(owner);
        let events = std::mem::take(&mut self.missile);
        (frame, events)
    }
    pub(super) fn missile_frame_snapshot(&self, owner: Option<NodeHandle>) -> MissileReleaseFrame {
        MissileReleaseFrame {
            owner,
            instance: self.instance,
            has_animation: self.ranged,
            live: self.live,
            ended: self.ended,
            prop_markers: self
                .missile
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
        }
    }
    pub(super) fn stats(&self) -> Value {
        json!({"driver":"pinned creature mode/play; actual Myth FrameCrossings actions",
            "source_age_seconds":self.time,
            "accepted_casts":self.accepted,"requests":self.requested,
            "overlay_active":!self.overlays.is_empty(),"overlay_samples":self.overlays,
            "one_shot_action":self.action,"live":self.live,"ended":self.ended,
            "source_event_scans":self.event_scans,"source_event_markers":self.event_markers})
    }
}

impl PoseBehavior {
    /// Return true when this production rig is owned by the source driver.
    pub(super) fn update_source_driver(&mut self, scene: &mut Scene) -> bool {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        let Some(mut source) = state.source_driver.take() else {
            return false;
        };
        let result = (|| -> Result<()> {
            let mixer = scene
                .animation_mixers
                .get(self.root)
                .context("source hero mixer absent")?;
            if let Some(action) = source
                .action
                .as_ref()
                .and_then(|name| mixer.get_action(name))
            {
                source.live = state.alive && !action.is_finished();
                source.ended |= action.is_finished();
            }
            state.source_ticks += 1;
            if state.pose_parked {
                state.parked_pose_frames += 1;
                state.frame_dt = 0.;
                return Ok(());
            }
            let mut locals = math::rest_locals(&self.source.skeleton);
            let audits = pose_audits_enabled();
            let mut plain = audits.then(|| locals.clone());
            source.overlays.clear();
            let mut material: Option<(usize, f32, f32, String)> = None;
            let mut count = 0;
            for node in &source.pose_nodes {
                let binding = source
                    .bindings
                    .get(node)
                    .context("source pose lane absent")?;
                let action = mixer
                    .get_action(&binding.action)
                    .context("source hero action absent")?;
                if !action.enabled || action.weight <= 0. {
                    continue;
                }
                let clip = self
                    .source
                    .animations
                    .iter()
                    .find(|clip| clip.seq_index == binding.sequence)
                    .context("raw source sequence absent")?;
                let sampled = sample_locals(&self.source.skeleton, clip, action.time);
                for (index, (local, sample)) in locals.iter_mut().zip(&sampled).enumerate() {
                    if binding
                        .mask
                        .as_ref()
                        .map_or(!binding.masked || self.source.upper_mask[index], |mask| {
                            mask[index]
                        })
                    {
                        local.accumulate(sample, action.weight);
                    }
                    if !binding.masked {
                        if let Some(plain) = &mut plain {
                            plain[index].accumulate(sample, action.weight);
                        }
                    }
                }
                if binding.masked {
                    source.overlays.push((action.time, action.weight));
                } else if material.as_ref().is_none_or(|m| action.weight >= m.2) {
                    material = Some((
                        binding.sequence,
                        action.time,
                        action.weight,
                        binding.action.clone(),
                    ));
                }
                count += 1;
            }
            if count == 0 {
                return Ok(());
            }
            // CloseHand clamps HandsClosed through its source key windows,
            // on the occupied hand's finger subtrees only (0x479660).
            for (hand, poses) in source.grip_poses.iter().enumerate() {
                if source.hand_grip[hand] {
                    for &(bone, rotation) in poses {
                        if let Some(local) = locals.get_mut(usize::from(bone)) {
                            local.accumulate_rotation(Quat::from_array(rotation), 8.);
                        }
                    }
                }
            }
            if let Some(previous) = &state.previous_animated {
                for (index, (local, previous)) in locals.iter_mut().zip(previous).enumerate() {
                    local.keep_unkeyed(previous);
                    if let Some(plain) = &mut plain {
                        plain[index].keep_unkeyed(previous);
                    }
                }
            }
            math::apply_globals(&mut locals, &self.source.globals, source.time);
            if let Some(plain) = &mut plain {
                math::apply_globals(plain, &self.source.globals, source.time);
            }
            state.previous_animated = Some(locals.clone());
            math::apply_twist_with_mount(
                &self.source.skeleton,
                &mut locals,
                state.yaw_gap,
                state.twist_mounted,
            );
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
                    .context("source hero root missing")?,
                    self.camera
                        .lock()
                        .expect("actor camera poisoned")
                        .and_then(|camera| camera.world(scene))
                        .context("source hero billboard camera missing")?,
                ))
            } else {
                None
            };
            let models = math::compose_with_view(&self.source.skeleton, &locals, view)?;
            if let Some(plain) = &plain {
                let base_models = math::compose_with_view(&self.source.skeleton, plain, view)?;
                state.lower_error = state.lower_error.max(
                    models
                        .iter()
                        .zip(base_models)
                        .enumerate()
                        .filter(|(i, _)| !self.source.upper_mask[*i])
                        .map(|(_, (a, b))| matrix_error(*a, b))
                        .fold(0., f32::max),
                );
            }
            let c = math::basis();
            let ci = c.inverse();
            for (i, &node) in self.joints.iter().enumerate() {
                let matrix = c * imported_local(&models, self.parents[i], i) * ci;
                let (scale, rotation, position) =
                    decompose_safe(matrix, self.previous_rotations[i]);
                ensure!(
                    scale.is_finite() && rotation.is_finite() && position.is_finite(),
                    "source hero bone {i} nonfinite"
                );
                self.previous_rotations[i] = rotation;
                if audits {
                    state.trs_error = state.trs_error.max(matrix_error(
                        matrix,
                        Mat4::from_scale_rotation_translation(scale, rotation, position),
                    ));
                }
                scene.edit_node_transform(node, |t| {
                    t.position = position;
                    t.rotation = rotation;
                    t.scale = scale;
                });
                scene.set_node_local_affine_override(node, Some(Affine3A::from_mat4(matrix)));
            }
            if let Some((sequence, time, _, name)) = material {
                state.material_sequence = Some((sequence, time));
                state.base = name;
            }
            state.frames += 1;
            state.layered_frames += u64::from(!source.overlays.is_empty());
            state.frame_dt = 0.;
            Ok(())
        })();
        if let Err(error) = result {
            state.error = Some(format!("source driver pose: {error:#}"));
        }
        state.source_driver = Some(source);
        true
    }
}

impl ActorPoseHandle {
    /// Source fire_anim_events phase: read the actual player after the one
    /// driver pass and before EntityVisuals can replace its body. This never
    /// advances a mixer, source clock, pose, or a second event cursor.
    pub fn scan_source_events(&self, scene: &Scene, root: NodeHandle) -> Result<()> {
        self.scan_source_event_tracks(scene, root, true)
    }

    /// Synthetic mounts contribute their own sound and shake keys. Combat,
    /// death/loot, missile and visual footplant readers still own the unit.
    pub(crate) fn scan_mounted_audio_events(&self, scene: &Scene, root: NodeHandle) -> Result<()> {
        self.scan_source_event_tracks(scene, root, false)
    }

    fn scan_source_event_tracks(
        &self,
        scene: &Scene,
        root: NodeHandle,
        body_events: bool,
    ) -> Result<()> {
        let mut state = self.state.lock().expect("actor pose state poisoned");
        let Some(mut source) = state.source_driver.take() else {
            return Ok(());
        };
        let result = (|| -> Result<()> {
            let mixer = scene
                .animation_mixers
                .get(root)
                .context("source event mixer absent")?;
            if state.pose_parked && !state.more_audible {
                for memory in &mut source.markers {
                    memory.clear_source_track();
                }
            }
            // Source fire_anim_events owns independent base/overlay memories.
            // A newly accepted base shot must never be sampled on an older upper
            // shot's clock. Wound blend tracks are intentionally absent here.
            for track in &source.event_tracks {
                let action = mixer
                    .get_action(&track.action)
                    .context("source live event action missing")?;
                let mut markers = source.markers[usize::from(track.overlay)].sample_source_track(
                    &track.clip,
                    &track.action,
                    action,
                    !state.pose_parked || state.more_audible,
                );
                source.event_scans += u64::from(!state.pose_parked || state.more_audible);
                source.event_markers += markers.len() as u64;
                for marker in &mut markers {
                    marker.world_point = menilla_assets::source_attachments::event_point(
                        scene,
                        root,
                        marker.bone,
                        marker.offset,
                        marker.source_point,
                    )
                    .map(|point| point.to_array());
                    if let Some((_, attack, instance)) = source.identities.get(&track.action) {
                        marker.attack_id = *attack;
                        marker.instance = *instance;
                    }
                }
                // One independent source AnimSoundEvent reader. In particular
                // $DTH is meaningful after death; accepted-attack/audio gates
                // below must not swallow it or steal another reader's keys.
                if body_events {
                    source.model_markers.extend(markers.iter().cloned());
                    source.melee_markers.extend(markers.iter().cloned());
                    source.footplants.extend(
                        markers
                            .iter()
                            .filter(|event| {
                                crate::runtime::source_model_shakes::footfall_side(&event.ident)
                                    .is_some()
                            })
                            .cloned(),
                    );
                }
                // Every unit vocal arm is an independent AnimSoundEvent reader,
                // including keys on a dead body and without an accepted attack.
                source.vocals.extend(
                    markers
                        .iter()
                        .filter(|e| {
                            matches!(
                                &e.ident,
                                b"$CSD"
                                    | b"$ESD"
                                    | b"$TRD"
                                    | b"$FD1"
                                    | b"$FD2"
                                    | b"$FD3"
                                    | b"$FD4"
                                    | b"$FDX"
                                    | b"$WNG"
                                    | b"$WGG"
                            )
                        })
                        .cloned(),
                );
                source.sounds.extend(
                    markers
                        .iter()
                        .filter(|e| benilla_formats::doodad_animation::sound_event(e.ident))
                        .cloned(),
                );
                // $DTH and visual shakes survive the attack/alive gate.
                source.model_shakes.extend(
                    markers
                        .iter()
                        .filter(|event| {
                            crate::runtime::source_model_shakes::is_shake_event(&event.ident)
                        })
                        .cloned(),
                );
                // Source fire_anim_events has no alive filter. FSD is an
                // independent reader; accepted attacks still keep their gate.
                source.footsteps.extend(
                    markers
                        .iter()
                        .filter(|event| event.ident == *b"$FSD")
                        .cloned(),
                );
                if body_events && state.alive {
                    source.audio.extend(
                        markers
                            .iter()
                            .filter(|e| {
                                e.attack_id != 0
                                    || matches!(
                                        &e.ident,
                                        b"$CSS" | b"$AH0" | b"$AH1" | b"$AH2" | b"$AH3" | b"$CAH"
                                    )
                            })
                            .cloned(),
                    );
                    source.missile.extend(markers);
                }
            }
            Ok(())
        })();
        if let Err(error) = &result {
            state.error = Some(format!("source event scan: {error:#}"));
        }
        state.source_driver = Some(source);
        result
    }
}
