//! Material clocks ported from pinned benilla, without its Bevy ECS bindings.
//!
//! Source: benilla `7a403d0506fc4958f9aedb1f358d8032e3720240`,
//! `benilla-world/src/doodad_anim/mat_anim.rs` (`MatAnim`, `playing_seq`,
//! `UvAnimEntry`, `TintAnimEntry`, registration and ticking),
//! `benilla-world/src/mat_anim_table.rs::affine_row`, and
//! `benilla-app/src/entities/spell_fx/mod.rs::tick_fx_tint`.
//! Copyright and license notices are retained in this crate's upstream notices.
//!
//! The already migrated `benilla_formats` evaluates the tracks. This module only
//! replaces entity/player queries and table writes with explicit inputs/outputs.
//! Call alpha sampling before visibility, even for hidden batches. Material
//! instances with different hosts must not share this mutable clock state.
//!
//! Preserved upstream deviations: the heaviest base clip wins a crossfade,
//! rather than blending material samples; shared UV/tint tracks use one scene
//! phase. Effect RGB uses age, not the host sequence (the pinned effect path
//! does not consume `rgb_seq`). Neither behavior is silently improved here.

use benilla_formats::{AlphaAnim, RenderSubmesh, RgbAnim, SeqLoops, UvAnim};
use std::sync::Arc;

/// One active animation, resolved to its original M2 sequence index. Overlay
/// clips must be marked: their bone mask does not change the material sequence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayingClip {
    pub sequence: usize,
    pub elapsed: f32,
    pub weight: f32,
    pub is_overlay: bool,
}

/// Backend-free `playing_seq`. The iterator order is the host's player order;
/// `max_by` deliberately preserves upstream's last-wins behavior on equal weights.
pub fn playing_sequence(
    clips: impl IntoIterator<Item = PlayingClip>,
    idle_sequence: Option<usize>,
) -> Option<(usize, f32)> {
    clips
        .into_iter()
        .filter(|clip| !clip.is_overlay)
        .max_by(|a, b| a.weight.total_cmp(&b.weight))
        .map(|clip| (clip.sequence, clip.elapsed))
        .or_else(|| idle_sequence.map(|seq| (seq, 0.0)))
}

/// Registered name for the second full-body lane on phase-animated transport props.
pub fn carrier_blend_action_name(sequence: usize) -> String {
    format!("carrier-blend-{sequence}")
}

/// Resolve a source sequence from the mixer's participating full-body actions.
/// Upper-body and sheath aliases share their base clip but have separate clocks.
pub fn playing_model_sequence(
    mixer: &myth::animation::AnimationMixer,
    mut identify: impl FnMut(&myth::animation::AnimationAction) -> Option<usize>,
) -> Option<(usize, f32)> {
    mixer
        .playing_actions()
        .filter_map(|(handle, action)| {
            let primary = mixer.get_action(&action.clip().name)?;
            let sequence = identify(action)?;
            if !std::ptr::eq(primary, action) {
                let blend = mixer.get_action(&carrier_blend_action_name(sequence))?;
                if !std::ptr::eq(blend, action) {
                    return None;
                }
            }
            Some((action.weight, handle, sequence, action.time))
        })
        // Existing Menilla players break equal weights in registered slot order,
        // independent of when the two base actions started or were paused.
        .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, _, sequence, time)| (sequence, time))
}

#[cfg(test)]
mod playing_model_tests {
    use super::*;
    use myth::animation::{AnimationAction, AnimationClip, AnimationMixer};

    #[test]
    fn host_sequence_uses_participating_full_body_actions() {
        let mut mixer = AnimationMixer::new();
        let register = |mixer: &mut AnimationMixer, name: &str| {
            let clip = Arc::new(AnimationClip {
                name: name.into(),
                duration: 2.,
                tracks: vec![],
                events: vec![],
            });
            // SceneExt installs authored base actions disabled. Menilla's masked
            // aliases use AnimationAction's constructor defaults.
            let mut base = AnimationAction::new(Arc::clone(&clip));
            base.enabled = false;
            mixer.add_action(base);
            clip
        };
        register(&mut mixer, "idle");
        let walk = register(&mut mixer, "walk");
        mixer.add_action_named(
            carrier_blend_action_name(5),
            AnimationAction::new(Arc::clone(&walk)),
        );
        mixer.add_action_named("upper".into(), AnimationAction::new(Arc::clone(&walk)));
        mixer.add_action_named("sheath".into(), AnimationAction::new(walk));
        let selected = |mixer: &AnimationMixer| {
            playing_model_sequence(mixer, |a| match a.clip().name.as_str() {
                "idle" => Some(0),
                "walk" => Some(5),
                _ => None,
            })
        };
        assert_eq!(
            selected(&mixer),
            None,
            "registered defaults have no active clock"
        );
        mixer.action("idle").unwrap().play().set_time(0.4).pause();
        let old_pick = mixer
            .actions()
            .map(|(_, action)| action)
            .filter(|action| action.enabled)
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
            .unwrap();
        assert!(std::ptr::eq(old_pick, mixer.get_action("sheath").unwrap()));
        assert_eq!(
            selected(&mixer),
            Some((0, 0.4)),
            "unplayed alias cannot claim weight one"
        );
        mixer
            .action("upper")
            .unwrap()
            .play()
            .set_weight(8.)
            .set_time(1.2);
        mixer.action("sheath").unwrap().play().set_weight(9.);
        assert_eq!(
            selected(&mixer),
            Some((0, 0.4)),
            "masked aliases have independent clocks"
        );
        mixer.stop("idle");
        assert_eq!(selected(&mixer), None);
        mixer.action("walk").unwrap().play().set_time(1.);
        mixer.action("idle").unwrap().play().set_time(0.5);
        assert_eq!(
            selected(&mixer),
            Some((5, 1.)),
            "base weight tie keeps registered order"
        );
        mixer.action("idle").unwrap().set_weight(2.);
        assert_eq!(selected(&mixer), Some((0, 0.5)));
        mixer
            .action("carrier-blend-5")
            .unwrap()
            .play()
            .set_time(0.8)
            .set_weight(3.);
        assert_eq!(
            selected(&mixer),
            Some((5, 0.8)),
            "transport full-body blend owns its clock"
        );
        mixer
            .action("carrier-blend-5")
            .unwrap()
            .set_weight(2.)
            .pause();
        assert_eq!(
            selected(&mixer),
            Some((5, 0.8)),
            "same weight still follows slot order"
        );
        mixer.stop("carrier-blend-5");
        assert_eq!(selected(&mixer), Some((0, 0.5)));
        mixer
            .action("idle")
            .unwrap()
            .set_loop_mode(myth::animation::LoopMode::Once)
            .set_time(2.);
        assert!(mixer.get_action("idle").unwrap().is_finished());
        assert_eq!(
            selected(&mixer),
            Some((0, 2.)),
            "a held endpoint remains selected"
        );
    }
}

/// Resolve these values from the animation/scene host each frame. A missing
/// player is `playing: None`; it is not equivalent to a non-hosted instance.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostFrame {
    pub playing: Option<(usize, f32)>,
    pub scene_seconds: Option<f64>,
}

/// Per-batch alpha state; source `MatAnim` without entity ownership. Visibility
/// and render-alpha composition stay with the caller, as they do upstream.
#[derive(Clone, Debug)]
pub struct AlphaAnimation {
    anim: Arc<AlphaAnim>,
    follows_host: bool,
    sequence: Option<usize>,
    spawned_at: f32,
    frozen: bool,
    global_sequence_attach: Option<f64>,
    current: f32,
}

impl AlphaAnimation {
    pub fn pinned(anim: Arc<AlphaAnim>, spawned_at: f32, frozen: bool) -> Self {
        let current = anim.sample(None, 0.0, 0.0);
        Self {
            anim,
            follows_host: false,
            sequence: None,
            spawned_at,
            frozen,
            global_sequence_attach: None,
            current,
        }
    }

    pub fn following(anim: Arc<AlphaAnim>) -> Self {
        Self::pinned(anim, 0.0, false).following_host(true)
    }

    /// Source held-item `MatAnim::resting`: slot zero, world-age band clock.
    pub fn resting(anim: Arc<AlphaAnim>) -> Self {
        Self::pinned(anim, 0.0, false)
    }

    pub fn effect(anim: Arc<AlphaAnim>, spawned_at: f32, sequence: Option<usize>) -> Self {
        let mut state = Self::pinned(anim, spawned_at, false);
        state.sequence = sequence;
        state.current = state.anim.sample(sequence, 0.0, 0.0);
        state
    }

    pub fn following_host(mut self, follows_host: bool) -> Self {
        self.follows_host = follows_host;
        self
    }

    pub fn current(&self) -> f32 {
        self.current
    }

    pub fn sample(&mut self, world_seconds: f64, host: HostFrame) -> f32 {
        if self.frozen {
            return self.current;
        }
        // The original has f32 band time and f64 global time. In particular do
        // not round a long-running scene's gseq clock to f32 before subtraction.
        let now = world_seconds as f32;
        let host = if self.follows_host {
            host
        } else {
            HostFrame::default()
        };
        let elapsed = match host.playing {
            Some((sequence, elapsed)) => {
                self.sequence = Some(sequence);
                elapsed
            }
            None if self.follows_host => 0.0,
            None => now - self.spawned_at,
        };
        let shared = host.scene_seconds.unwrap_or(world_seconds);
        let attach = *self.global_sequence_attach.get_or_insert(shared);
        self.current = self.anim.sample(self.sequence, elapsed, shared - attach);
        self.current
    }
}

/// Absolute shader inputs. UV affine is the pinned table encoding:
/// `[cos - 1, sin, scale_x - 1, scale_y - 1]`. Static tint already baked into
/// vertex colors must not be multiplied into `tint` a second time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialSample {
    pub alpha: f32,
    pub uv_offset: [f32; 2],
    pub uv_affine: [f32; 4],
    pub stage1_uv_offset: [f32; 2],
    pub stage1_uv_affine: [f32; 4],
    pub tint: [f32; 3],
}

impl Default for MaterialSample {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            uv_offset: [0.0; 2],
            uv_affine: [0.0; 4],
            stage1_uv_offset: [0.0; 2],
            stage1_uv_affine: [0.0; 4],
            tint: [1.0; 3],
        }
    }
}

#[derive(Clone, Debug)]
enum UvLane {
    Shared(Option<Arc<UvAnim>>),
    PerSequence {
        sequences: Option<Arc<SeqLoops<[f32; 2]>>>,
        single: Option<Arc<UvAnim>>,
    },
    Effect {
        sequences: Option<Arc<SeqLoops<[f32; 2]>>>,
        single: Option<Arc<UvAnim>>,
        attached_at: f32,
    },
}

#[derive(Clone, Debug)]
struct UvAnimation {
    stage1: bool,
    lane: UvLane,
    rotation: Option<Arc<SeqLoops<[f32; 4]>>>,
    scale: Option<Arc<SeqLoops<[f32; 2]>>>,
    seed: [f32; 2],
}

impl UvAnimation {
    fn sample(&self, now: f32, global: f64, playing: Option<(usize, f32)>) -> ([f32; 2], [f32; 4]) {
        // Upstream UvAnimEntry::host returns None for Shared. The caller may
        // pass its model host frame for alpha while this UV lane has no host.
        let playing = if matches!(self.lane, UvLane::Shared(_)) {
            None
        } else {
            playing
        };
        let uv = match &self.lane {
            UvLane::Shared(anim) => anim.as_ref().map_or([0.0; 2], |a| {
                a.sample(if self.stage1 {
                    a.clock(now, global)
                } else {
                    now
                })
            }),
            UvLane::PerSequence { sequences, single } => playing
                .and_then(|(sequence, band)| {
                    sequences
                        .as_ref()
                        .map_or(single.as_deref(), |s| s.seq(Some(sequence)))
                        .map(|a| a.sample(a.clock(band, global)))
                })
                .unwrap_or([0.0; 2]),
            UvLane::Effect {
                sequences,
                single,
                attached_at,
            } => {
                let age = now - attached_at;
                let band = playing.map_or(age, |(_, elapsed)| elapsed);
                sequences
                    .as_ref()
                    .map_or(single.as_deref(), |s| s.seq(playing.map(|(seq, _)| seq)))
                    .map_or([0.0; 2], |a| a.sample(a.clock(band, f64::from(age))))
            }
        };
        // Preserve the seed/delta/add ordering rather than replacing it with a
        // superficially equivalent quantized absolute value (f32 rounding).
        let offset =
            std::array::from_fn(|i| self.seed[i] + (quantize(uv[i], 4096.0) - self.seed[i]));
        let (band, global) = match &self.lane {
            UvLane::Shared(_) => (now, global),
            UvLane::PerSequence { .. } => (playing.map_or(now, |(_, t)| t), global),
            UvLane::Effect { attached_at, .. } => {
                let age = now - attached_at;
                (playing.map_or(age, |(_, t)| t), f64::from(age))
            }
        };
        let sequence = playing.map(|(sequence, _)| sequence);
        let quaternion = self
            .rotation
            .as_ref()
            .and_then(|r| r.seq(sequence))
            .map_or([0.0, 0.0, 0.0, 1.0], |a| a.sample(a.clock(band, global)));
        let scale = self
            .scale
            .as_ref()
            .and_then(|r| r.seq(sequence))
            .map_or([1.0; 2], |a| a.sample(a.clock(band, global)));
        // Deliberately do not normalize the component-lerped quaternion.
        let (cos, sin) = benilla_formats::rotation_2x2(quaternion);
        (offset, [cos - 1.0, sin, scale[0] - 1.0, scale[1] - 1.0])
    }

    fn effect_lane(&self) -> bool {
        matches!(self.lane, UvLane::Effect { .. })
    }
}

#[derive(Clone, Debug)]
enum TintAnimation {
    Shared {
        anim: Arc<RgbAnim>,
        seed: [f32; 3],
    },
    PerSequence {
        sequences: Arc<SeqLoops<[f32; 3]>>,
        seed: [f32; 3],
    },
    Effect {
        anim: Arc<RgbAnim>,
        attached_at: f32,
    },
}

impl TintAnimation {
    fn sample(&self, now: f32, global: f64, playing: Option<(usize, f32)>) -> [f32; 3] {
        let (rgb, seed) = match self {
            Self::Shared { anim, seed } => (anim.sample(now), seed),
            Self::PerSequence { sequences, seed } => {
                let rgb = playing
                    .and_then(|(seq, band)| {
                        sequences
                            .seq(Some(seq))
                            .map(|a| a.sample(a.clock(band, global)))
                    })
                    .unwrap_or([1.0; 3]);
                (rgb, seed)
            }
            // Source tick_fx_tint writes this unquantized, on the world's age
            // (not scene override or the base animation player's seek time).
            Self::Effect { anim, attached_at } => return anim.sample(now - attached_at),
        };
        std::array::from_fn(|i| seed[i] + (quantize(rgb[i], 255.0) - seed[i]))
    }
}

/// A batch's material clocks. The backend stores this per placement whenever
/// sequence or alpha depends on that placement; a shared material may be used
/// only for shared-clock UV/tint lanes. No GPU resources or player IDs live here.
#[derive(Clone, Debug)]
pub struct MaterialAnimation {
    pub alpha: Option<AlphaAnimation>,
    uv: Option<UvAnimation>,
    stage1_uv: Option<UvAnimation>,
    tint: Option<TintAnimation>,
    current: MaterialSample,
}

/// The actual source spawn route decides which registries exist. A model's
/// animation player alone does not imply per-sequence material registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelAnimationKind {
    Unit,
    Equipment,
    GameObject,
    PlacedDoodad,
}

impl MaterialAnimation {
    /// Registered channels whose source sample is retained while not drawn.
    /// Alpha and the effect-age lanes remain live independently of visibility.
    pub fn visibility_deferred_channels(&self) -> [bool; 3] {
        [self.uv.as_ref().is_some_and(|v| !v.effect_lane()),
         self.stage1_uv.as_ref().is_some_and(|v| !v.effect_lane()),
         self.tint.as_ref().is_some_and(|v| !matches!(v, TintAnimation::Effect { .. }))]
    }
    /// Source call-chain policy: entity `attach/dress`, held `equipment/spawn`,
    /// or placed `terrain_stream/spawn/assemble`. `rig_host` is only consulted
    /// by the placed-model route, whose per-sequence registry needs a rig root.
    pub fn for_model(
        mesh: &RenderSubmesh,
        spawned_at: f32,
        kind: ModelAnimationKind,
        rig_host: bool,
        frozen: bool,
    ) -> Self {
        let per_sequence = match kind {
            ModelAnimationKind::Unit | ModelAnimationKind::Equipment => false,
            ModelAnimationKind::GameObject => true,
            ModelAnimationKind::PlacedDoodad => rig_host,
        };
        let mut state = Self::entity(mesh, spawned_at, per_sequence, frozen);
        match kind {
            ModelAnimationKind::Unit | ModelAnimationKind::GameObject => {
                state.alpha = mesh
                    .alpha_anim
                    .clone()
                    .map(Arc::new)
                    .map(AlphaAnimation::following);
            }
            ModelAnimationKind::Equipment => {
                state.alpha = mesh
                    .alpha_anim
                    .clone()
                    .map(Arc::new)
                    .map(AlphaAnimation::resting);
            }
            ModelAnimationKind::PlacedDoodad => {
                state.alpha = mesh
                    .alpha_anim
                    .clone()
                    .map(Arc::new)
                    .map(|anim| AlphaAnimation::pinned(anim, spawned_at, frozen));
                // The pinned placed-model lane registers translation only.
                // Affine registration belongs to entity/effect spawn routes.
                let stage1 = crate::model_material::accepted_stage1(mesh);
                if (mesh.uv_seq.is_some() || stage1.is_some_and(|s| s.uv_seq.is_some())) && rig_host
                    || mesh.uv_anim.as_ref().is_some_and(|a| a.period > 0.0)
                    || stage1.is_some_and(|s| s.uv_anim.as_ref().is_some_and(|a| a.period > 0.0))
                {
                    for uv in [&mut state.uv, &mut state.stage1_uv].into_iter().flatten() {
                        uv.rotation = None;
                        uv.scale = None;
                    }
                } else {
                    state.uv = None;
                    state.stage1_uv = None;
                }
            }
        }
        match kind {
            ModelAnimationKind::Unit | ModelAnimationKind::Equipment => state.tint = None,
            // Source owns only differing-slot tints for GameObjects; its shared
            // entity material construction does not register a shared RGB loop.
            ModelAnimationKind::GameObject if mesh.rgb_seq.is_none() => state.tint = None,
            _ => {}
        }
        state.current.alpha = state.alpha.as_ref().map_or(1.0, AlphaAnimation::current);
        state
    }

    /// Entity/placed-model registration (`register_entity_uv`, `register_tint`).
    /// `follows_host` means the caller resolves an actual base animation host.
    pub fn entity(mesh: &RenderSubmesh, spawned_at: f32, follows_host: bool, frozen: bool) -> Self {
        let stage1 = crate::model_material::accepted_stage1(mesh).filter(|s| !s.env_map);
        // Either stage's differing slots select one placement-owned clock for both stages.
        let per_sequence =
            follows_host && (mesh.uv_seq.is_some() || stage1.is_some_and(|s| s.uv_seq.is_some()));
        let seed_uv = mesh.uv_anim.as_ref().map_or([0.0; 2], |a| a.sample(0.0));
        let seed_tint = mesh.rgb_anim.as_ref().map_or([1.0; 3], |a| a.sample(0.0));
        let alpha = mesh.alpha_anim.clone().map(Arc::new).map(|anim| {
            if follows_host {
                AlphaAnimation::following(anim)
            } else {
                AlphaAnimation::pinned(anim, spawned_at, frozen)
            }
        });
        let uv_animates = mesh.uv_seq.is_some()
            || mesh.uv_rot_seq.is_some()
            || mesh.uv_scale_seq.is_some()
            || mesh.uv_anim.as_ref().is_some_and(|a| a.period > 0.0);
        let uv = uv_animates.then(|| UvAnimation {
            stage1: false,
            lane: match per_sequence {
                true => UvLane::PerSequence {
                    sequences: mesh.uv_seq.clone().map(Arc::new),
                    single: mesh.uv_anim.clone().map(Arc::new),
                },
                _ => UvLane::Shared(
                    mesh.uv_anim
                        .clone()
                        .filter(|a| a.period > 0.0)
                        .map(Arc::new),
                ),
            },
            rotation: mesh.uv_rot_seq.clone().map(Arc::new),
            scale: mesh.uv_scale_seq.clone().map(Arc::new),
            seed: seed_uv,
        });
        let stage1_uv = stage1.and_then(|s| {
            let animates = s.uv_seq.is_some()
                || s.uv_rot_seq.is_some()
                || s.uv_scale_seq.is_some()
                || s.uv_anim.as_ref().is_some_and(|a| a.period > 0.0);
            animates.then(|| UvAnimation {
                stage1: true,
                lane: if per_sequence {
                    UvLane::PerSequence {
                        sequences: s.uv_seq.clone(),
                        single: s.uv_anim.clone(),
                    }
                } else {
                    UvLane::Shared(s.uv_anim.clone())
                },
                rotation: s.uv_rot_seq.clone(),
                scale: s.uv_scale_seq.clone(),
                seed: s.uv_anim.as_ref().map_or([0.0; 2], |a| a.sample(0.0)),
            })
        });
        let tint = match (&mesh.rgb_seq, follows_host) {
            (Some(sequences), true) => Some(TintAnimation::PerSequence {
                sequences: Arc::new(sequences.clone()),
                seed: seed_tint,
            }),
            _ => mesh
                .rgb_anim
                .clone()
                .filter(|a| a.period > 0.0)
                .map(|anim| TintAnimation::Shared {
                    anim: Arc::new(anim),
                    seed: seed_tint,
                }),
        };
        let current = MaterialSample {
            alpha: alpha.as_ref().map_or(1.0, AlphaAnimation::current),
            uv_offset: seed_uv,
            stage1_uv_offset: stage1
                .and_then(|s| s.uv_anim.as_ref())
                .map_or([0.0; 2], |a| a.sample(0.0)),
            tint: seed_tint,
            ..Default::default()
        };
        Self {
            alpha,
            uv,
            stage1_uv,
            tint,
            current,
        }
    }

    /// Spell-effect attach: own alpha/UV/tint clocks, initialized immediately so
    /// an effect attached after this frame's material tick has correct first UVs.
    pub fn effect(
        mesh: &RenderSubmesh,
        attached_at: f32,
        sequence: Option<usize>,
        follows_host: bool,
    ) -> Self {
        let mut state = Self::entity(mesh, attached_at, false, false);
        state.alpha = mesh.alpha_anim.clone().map(Arc::new).map(|anim| {
            AlphaAnimation::effect(anim, attached_at, sequence).following_host(follows_host)
        });
        state.current.alpha = state.alpha.as_ref().map_or(1.0, AlphaAnimation::current);
        if mesh.uv_anim.is_some()
            || mesh.uv_seq.is_some()
            || mesh.uv_rot_seq.is_some()
            || mesh.uv_scale_seq.is_some()
        {
            let seed = mesh
                .uv_seq
                .as_ref()
                .and_then(|a| a.seq(None))
                .or(mesh.uv_anim.as_ref())
                .map_or([0.0; 2], |a| a.sample(0.0));
            let uv = UvAnimation {
                stage1: false,
                lane: UvLane::Effect {
                    sequences: mesh.uv_seq.clone().map(Arc::new),
                    single: mesh.uv_anim.clone().map(Arc::new),
                    attached_at,
                },
                rotation: mesh.uv_rot_seq.clone().map(Arc::new),
                scale: mesh.uv_scale_seq.clone().map(Arc::new),
                seed,
            };
            (state.current.uv_offset, state.current.uv_affine) = uv.sample(attached_at, 0.0, None);
            state.uv = Some(uv);
        }
        state.tint = mesh.rgb_anim.clone().map(|anim| TintAnimation::Effect {
            anim: Arc::new(anim),
            attached_at,
        });
        if let Some(s) = crate::model_material::accepted_stage1(mesh).filter(|s| !s.env_map) {
            if s.uv_anim.is_some()
                || s.uv_seq.is_some()
                || s.uv_rot_seq.is_some()
                || s.uv_scale_seq.is_some()
            {
                let seed = s
                    .uv_seq
                    .as_ref()
                    .map_or(s.uv_anim.as_deref(), |s| s.seq(None))
                    .map_or([0.0; 2], |a| a.sample(0.0));
                let uv = UvAnimation {
                    stage1: true,
                    lane: UvLane::Effect {
                        sequences: s.uv_seq.clone(),
                        single: s.uv_anim.clone(),
                        attached_at,
                    },
                    rotation: s.uv_rot_seq.clone(),
                    scale: s.uv_scale_seq.clone(),
                    seed,
                };
                (
                    state.current.stage1_uv_offset,
                    state.current.stage1_uv_affine,
                ) = uv.sample(attached_at, 0.0, None);
                state.stage1_uv = Some(uv);
            }
        }
        state
    }

    pub fn current(&self) -> MaterialSample {
        self.current
    }

    pub fn animated(&self) -> bool {
        self.alpha.is_some() || self.uv.is_some() || self.stage1_uv.is_some() || self.tint.is_some()
    }

    pub(crate) fn needs_playing_sequence(&self) -> bool {
        self.alpha
            .as_ref()
            .is_some_and(|alpha| alpha.follows_host && !alpha.frozen)
            || matches!(self.tint, Some(TintAnimation::PerSequence { .. }))
            || self.uv.iter().chain(&self.stage1_uv)
                .any(|uv| !matches!(uv.lane, UvLane::Shared(_)))
    }

    /// Sample the authored factor before its caller decides draw admission.
    /// With no alpha channel the gate is one; retain the existing current sample.
    pub(crate) fn sample_alpha(&mut self, world_seconds: f64, host: HostFrame) -> f32 {
        let Some(alpha) = &mut self.alpha else {
            return 1.0;
        };
        self.current.alpha = alpha.sample(world_seconds, host);
        self.current.alpha
    }

    /// `drawn` is the post-visibility draw decision for UV/tint only. Alpha is
    /// always sampled first; its value must be composed with caller fade before
    /// deciding whether to publish/draw. Source capture freeze exempts effects.
    pub fn sample(
        &mut self,
        world_seconds: f64,
        host: HostFrame,
        drawn: bool,
        capture_frozen: bool,
    ) -> MaterialSample {
        self.sample_alpha(world_seconds, host);
        self.sample_after_alpha(world_seconds, host, drawn, capture_frozen)
    }

    /// Continue the same sample after the alpha-derived draw gate is known.
    pub(crate) fn sample_after_alpha(
        &mut self,
        world_seconds: f64,
        host: HostFrame,
        drawn: bool,
        capture_frozen: bool,
    ) -> MaterialSample {
        let world = world_seconds as f32;
        // Source UV/tint tick takes f64::from(now:f32), unlike alpha's f64 clock.
        let (now, global) = host
            .scene_seconds
            .map_or((world, f64::from(world)), |t| (t as f32, t));
        if let Some(uv) = &self.uv {
            if uv.effect_lane() || (drawn && !capture_frozen) {
                (self.current.uv_offset, self.current.uv_affine) =
                    uv.sample(now, global, host.playing);
            }
        }
        if let Some(uv) = &self.stage1_uv {
            if uv.effect_lane() || (drawn && !capture_frozen) {
                (self.current.stage1_uv_offset, self.current.stage1_uv_affine) =
                    uv.sample(now, global, host.playing);
            }
        }
        if let Some(tint) = &self.tint {
            if matches!(tint, TintAnimation::Effect { .. }) {
                self.current.tint = tint.sample(world, f64::from(world), host.playing);
            } else if drawn && !capture_frozen {
                self.current.tint = tint.sample(now, global, host.playing);
            }
        }
        self.current
    }
}

// benilla-assets/src/world_assets/mod.rs::quantize, unchanged arithmetic.
fn quantize(value: f32, n: f32) -> f32 {
    (value * n).round() / n
}

#[cfg(test)]
mod stage1_tests {
    use super::*;
    use benilla_formats::{KeyAnim, TextureStage};

    #[test]
    fn second_stage_selects_host_clocks_without_moving_the_first_stage_or_reviving_dead_slots() {
        let loop_uv = |end| KeyAnim {
            period: 2.0,
            step: false,
            wrap: false,
            gseq: false,
            keys: vec![(0.0, [0.0; 2]), (2.0, end)],
        };
        let mesh = RenderSubmesh {
            uv_anim: Some(loop_uv([2.0, 0.0])),
            stage1: Some(TextureStage {
                texture: Some("stage1.blp".into()),
                wrap_x: false,
                wrap_y: false,
                env_map: false,
                combine: 1,
                uv_anim: Some(Arc::new(loop_uv([8.0; 2]))),
                uv_seq: SeqLoops::new(vec![None, Some(loop_uv([2.0, 4.0]))]).map(Arc::new),
                uv_rot_seq: None,
                uv_scale_seq: SeqLoops::new(vec![
                    None,
                    Some(KeyAnim {
                        period: 0.0,
                        step: false,
                        wrap: false,
                        gseq: false,
                        keys: vec![(0.0, [2.0, 3.0])],
                    }),
                ])
                .map(Arc::new),
            }),
            ..Default::default()
        };
        let mut state = MaterialAnimation::entity(&mesh, 0.0, true, false);
        assert!(state.needs_playing_sequence());
        let host = HostFrame {
            playing: Some((1, 0.5)),
            scene_seconds: Some(90.0),
        };
        let live = state.sample(100.0, host, true, false);
        assert_eq!(live.uv_offset, [0.5, 0.0]);
        assert_eq!(live.stage1_uv_offset, [0.5, 1.0]);
        assert_eq!(live.uv_affine, [0.0; 4]);
        assert_eq!(live.stage1_uv_affine, [0.0, 0.0, 1.0, 2.0]);
        assert_eq!(
            state.sample(110.0, HostFrame::default(), false, false),
            live
        );
        let held = state.sample(110.0, HostFrame::default(), true, false);
        assert_eq!(held.uv_offset, [0.0; 2]);
        assert_eq!(held.stage1_uv_offset, [0.0; 2]);
        let mut effect = MaterialAnimation::effect(&mesh, 20.0, Some(0), true);
        let dead = effect.sample(
            20.75,
            HostFrame {
                playing: Some((0, 0.75)),
                scene_seconds: None,
            },
            true,
            false,
        );
        assert_eq!(dead.stage1_uv_offset, [0.0; 2]);
    }

    #[test]
    fn shared_uv_uses_scene_time_and_ignores_the_models_active_sequence() {
        let mesh = RenderSubmesh {
            uv_anim: Some(KeyAnim {
                period: 2.0,
                step: false,
                wrap: false,
                gseq: false,
                keys: vec![(0.0, [0.; 2]), (2.0, [2.; 2])],
            }),
            uv_rot_seq: SeqLoops::new(vec![None, Some(KeyAnim {
                period: 0.,
                step: false,
                wrap: false,
                gseq: false,
                keys: vec![(0., [0., 0., 1., 0.])],
            })]),
            ..Default::default()
        };
        let idle = HostFrame {
            playing: None,
            scene_seconds: Some(0.5),
        };
        let active = HostFrame {
            playing: Some((1, 1.5)),
            ..idle
        };
        let mut shared = MaterialAnimation::entity(&mesh, 0., true, false);
        assert!(!shared.needs_playing_sequence());
        let sample = shared.clone().sample(9., active, true, false);
        assert_eq!(sample, shared.sample(9., idle, true, false));
        assert_eq!(sample.uv_offset, [0.5; 2]);
        assert_eq!(sample.uv_affine, [0.; 4]);
    }
}
