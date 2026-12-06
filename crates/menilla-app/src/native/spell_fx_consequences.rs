//! Actual sound, animation, combat feedback and camera presentation of source kit/arrival edges.
use crate::{
    client::NativeSession,
    sound::{
        spell_fx::{SpellSoundInput as S, SpellSoundState},
        ViewerAudio,
    },
};
use anyhow::Result;
#[cfg(test)]
use menilla_world::effects::client::Owner;
use menilla_world::{
    effects::client::{Consequence as C, KitSoundProducer, RenderOwner},
    runtime::source_camera_shake::CameraShakes,
    sound::{ModelSoundOwner, SourceSoundEvent},
    WorldView,
};
use myth::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
#[derive(Default)]
pub(super) struct SpellConsequences {
    sound: SpellSoundState,
    shakes: CameraShakes,
    owners: BTreeSet<RenderOwner>,
    area_owners: BTreeSet<RenderOwner>,
    unbound: Vec<String>,
    failures: Vec<String>,
    model_events: Vec<SourceSoundEvent<ModelSoundOwner>>,
    model_live: HashSet<ModelSoundOwner>,
    model_shakes: Vec<menilla_world::runtime::source_model_shakes::ModelShakeEvent>,
}
impl SpellConsequences {
    pub(super) fn clear_camera_shakes(&mut self) {
        self.shakes.clear();
    }
    /// A map's object-manager cut is not OnExit(InWorld). Area loops close
    /// through their three-second destructor fade before the generic source
    /// reaper removes the remaining channels.
    pub(super) fn world_cut(&mut self, audio: &mut ViewerAudio) {
        if let Err(error) = audio.spell_sounds(
            &mut self.sound,
            self.area_owners
                .iter()
                .copied()
                .map(|owner| S::StopArea { owner }),
        ) {
            self.failures
                .push(format!("area sound world cut: {error:#}"));
        }
        // Source worldport despawns unit/missile source entities, whose source
        // channel destructor uses the de-click. It does not reset the ambient
        // model pool: only actual pooled registrations release, with their
        // last-record fades serviced by subsequent model-event frames.
        audio.clear_spell_sounds(&mut self.sound);
        audio.release_model_sounds();
        self.clear_books();
    }
    pub(super) fn clear(&mut self, audio: &mut ViewerAudio) {
        audio.clear_spell_sounds(&mut self.sound);
        audio.clear_model_sounds();
        self.clear_books();
    }
    fn clear_books(&mut self) {
        self.model_events.clear();
        self.model_live.clear();
        self.model_shakes.clear();
        self.shakes.clear();
        self.owners.clear();
        self.area_owners.clear();
    }
    /// One complete body/placed-model reader joins the existing CEffect pool
    /// inputs before its single sync. Model and spell shakes share one evaluator.
    pub(super) fn model_reader(
        &mut self,
        events: Vec<SourceSoundEvent<ModelSoundOwner>>,
        live: impl IntoIterator<Item = ModelSoundOwner>,
        shakes: Vec<menilla_world::runtime::source_model_shakes::ModelShakeEvent>,
    ) {
        self.model_events.extend(events);
        self.model_live.extend(live);
        self.model_shakes.extend(shakes);
    }
    pub(super) fn frame(
        &mut self,
        engine: &mut Engine,
        world: &mut WorldView,
        session: &mut NativeSession,
        audio: &mut ViewerAudio,
        combat_text: &mut super::combat_text::CombatTextBindings,
        effects: Vec<C>,
        now: f64,
        dt: f32,
    ) -> Result<()> {
        self.sound.begin_frame();
        let objects = session.objects();
        let entities = world.client_actor_entities();
        let positions: BTreeMap<_, _> = entities
            .iter()
            .filter_map(|actor| {
                let owner = actor.owner?.at_entity(actor.entity);
                let transform = world.client_actor_entity_world(engine, actor.entity)?;
                Some((owner, myth::prelude::Vec3::from(transform.translation)))
            })
            .collect();
        let position = |owner: RenderOwner| positions.get(&owner).copied();
        let areas: BTreeSet<_> = entities
            .iter()
            .filter(|a| !a.retiring)
            .filter_map(|a| {
                let owner = a.owner?;
                let record = objects
                    .object(owner.guid)
                    .filter(|r| r.allocation == owner.allocation)?;
                matches!(
                    &record.body,
                    menilla_session::world::ObjectBody::World {
                        kind: benilla_protocol::EntityKind::DynamicObject,
                        ..
                    }
                )
                .then_some(owner.at_entity(a.entity))
            })
            .collect();
        let live: BTreeSet<_> = positions.keys().copied().collect();
        let mut sounds = Vec::new();
        for owner in self
            .owners
            .difference(&live)
            .filter(|o| !self.area_owners.contains(o))
        {
            queue_sound(&mut sounds, S::Despawn { owner: *owner }, None, session);
        }
        self.owners = live;
        self.area_owners = areas;
        for owner in self.owners.iter().filter(|o| !self.area_owners.contains(o)) {
            if let Some(pos) = position(*owner) {
                queue_sound(
                    &mut sounds,
                    S::MoveOwner { owner: *owner, pos },
                    None,
                    session,
                );
            }
        }
        let impact_guid = |owner: RenderOwner| {
            let entity = owner.entity?;
            let record = objects.object(owner.guid)?;
            (record.allocation == owner.allocation
                && world.client_actor_entity_for_owner(owner.logical()) == Some(entity))
                .then_some(owner.guid)
        };
        let mut missed_arrivals = Vec::new();
        let mut animations = Vec::new();
        let mut model_events = std::mem::take(&mut self.model_events);
        let model_shakes = std::mem::take(&mut self.model_shakes);
        if let Some(table) = session.catalogs.spell_shakes.as_ref() {
            self.shakes.consume_model_events(
                &model_shakes,
                table,
                world.camera_pose().0,
                now as f32,
            );
        }

        for effect in effects {
            match &effect {
                C::KitPushSound { owner, kit, at } => queue_phase_sound(
                    &mut sounds,
                    S::Play {
                        owner: *owner,
                        spell_id: 0,
                        kit_sound: *kit,
                        cast_hold: false,
                        at: at.unwrap_or_else(|| session.spell_fx_stamp()),
                        position: position(*owner),
                    },
                    None,
                    -1,
                    session,
                ),
                C::ArrivalSound { owner, spell, kit } => queue_phase_sound(
                    &mut sounds,
                    S::Play {
                        owner: *owner,
                        spell_id: *spell,
                        kit_sound: *kit,
                        cast_hold: false,
                        at: session.spell_fx_stamp(),
                        position: position(*owner),
                    },
                    None,
                    0,
                    session,
                ),
                C::ArrivalSoundAt { position, kit } => queue_phase_sound(
                    &mut sounds,
                    S::PlayAt {
                        pos: *position,
                        kit_sound: *kit,
                    },
                    None,
                    0,
                    session,
                ),
                C::ModelSoundEvent {
                    serial,
                    ident,
                    kit,
                    position,
                } => model_events.push(SourceSoundEvent {
                    owner: ModelSoundOwner::ClientEffect(*serial),
                    ident: *ident,
                    kit: *kit,
                    position: position.to_array(),
                }),
                C::ModelOwners(owners) => self
                    .model_live
                    .extend(owners.iter().copied().map(ModelSoundOwner::ClientEffect)),
                C::KitSound {
                    producer,
                    owner,
                    spell,
                    kit,
                    hold,
                    at,
                } => queue_phase_sound(
                    &mut sounds,
                    S::Play {
                        owner: *owner,
                        spell_id: *spell,
                        kit_sound: *kit,
                        cast_hold: *hold,
                        at: at.unwrap_or_else(|| session.spell_fx_stamp()),
                        position: position(*owner),
                    },
                    None,
                    kit_sound_phase(producer),
                    session,
                ),
                C::MorphSound { owner, spell, kit } => queue_phase_sound(
                    &mut sounds,
                    S::Play {
                        owner: *owner,
                        spell_id: *spell,
                        kit_sound: *kit,
                        cast_hold: false,
                        at: session.spell_fx_stamp(),
                        position: position(*owner),
                    },
                    None,
                    5,
                    session,
                ),
                C::RebuiltSound { owner, at } => queue_phase_sound(
                    &mut sounds,
                    S::Rebuilt {
                        owner: *owner,
                        at: at.unwrap_or_else(|| session.spell_fx_stamp()),
                    },
                    None,
                    6,
                    session,
                ),
                C::ReplaySound {
                    owner,
                    spell,
                    kit,
                    hold,
                    at,
                } => queue_phase_sound(
                    &mut sounds,
                    S::Replay {
                        owner: *owner,
                        spell_id: *spell,
                        kit_sound: *kit,
                        cast_hold: *hold,
                        at: at.unwrap_or_else(|| session.spell_fx_stamp()),
                        position: position(*owner),
                    },
                    None,
                    6,
                    session,
                ),
                C::ReleaseSound { owner, at } => queue_sound(
                    &mut sounds,
                    S::Release {
                        owner: *owner,
                        at: at.unwrap_or_else(|| session.spell_fx_stamp()),
                    },
                    None,
                    session,
                ),
                C::StopKitSound { owner, kit, at } => queue_phase_sound(
                    &mut sounds,
                    S::StopKit {
                        owner: *owner,
                        kit_sound: *kit,
                    },
                    *at,
                    4,
                    session,
                ),
                C::StopSound { owner, spell, at } => queue_sound(
                    &mut sounds,
                    S::StopHold {
                        owner: *owner,
                        spell_id: *spell,
                    },
                    *at,
                    session,
                ),
                C::ChannelStopSound { owner, spell } => queue_phase_sound(
                    &mut sounds,
                    S::StopHold {
                        owner: *owner,
                        spell_id: *spell,
                    },
                    None,
                    kit_sound_phase(&KitSoundProducer::Channel),
                    session,
                ),
                C::AreaSound {
                    owner,
                    spell,
                    kit,
                    position,
                } => queue_sound(
                    &mut sounds,
                    S::Play {
                        owner: *owner,
                        spell_id: *spell,
                        kit_sound: *kit,
                        cast_hold: false,
                        at: session.spell_fx_stamp(),
                        position: Some(*position),
                    },
                    None,
                    session,
                ),
                C::AreaSoundMove { owner, position } => queue_sound(
                    &mut sounds,
                    S::MoveOwner {
                        owner: *owner,
                        pos: *position,
                    },
                    None,
                    session,
                ),
                C::AreaSoundStop(owner) => {
                    queue_sound(&mut sounds, S::StopArea { owner: *owner }, None, session)
                }
                C::SoundAt { position, kit } => queue_sound(
                    &mut sounds,
                    S::PlayAt {
                        pos: *position,
                        kit_sound: *kit,
                    },
                    None,
                    session,
                ),
                C::MissileSound { id, kit, position } => queue_sound(
                    &mut sounds,
                    S::MissileStart {
                        missile: *id,
                        kit_sound: *kit,
                        pos: *position,
                    },
                    None,
                    session,
                ),
                C::MissileMove { id, position } => queue_sound(
                    &mut sounds,
                    S::MissileMove {
                        missile: *id,
                        pos: *position,
                    },
                    None,
                    session,
                ),
                C::MissileStop { id } => {
                    queue_sound(&mut sounds, S::MissileStop { missile: *id }, None, session)
                }
                C::Shake {
                    owner,
                    position: at,
                    group,
                } => {
                    if let (Some(table), Some(pos)) = (
                        session.catalogs.spell_shakes.as_ref(),
                        at.or_else(|| owner.and_then(position)),
                    ) {
                        self.shakes.add_group(*group, table, pos, now as f32);
                    }
                }
                C::Animation { .. }
                | C::PriorAnimation { .. }
                | C::Wound(_)
                | C::Defense { .. } => {}
                C::AuraBodyBegin { .. } | C::AuraBodyReap { .. } | C::BodyRelease(_) => {}
                C::ModelError { path, error } => {
                    let message = format!("{path}: {error}");
                    if !self.failures.contains(&message) {
                        self.failures.push(message);
                    }
                }
                C::UnboundCharProc { owner, spell, kind } => {
                    let message = format!("CharProc {kind} spell {spell} unit {}", owner.guid);
                    if !self.unbound.contains(&message) {
                        self.unbound.push(message);
                    }
                }
                C::Miss {
                    caster,
                    target,
                    spell,
                    code,
                } => {
                    combat_text.miss_bound(world, session, *caster, *target, *spell, *code);
                    // Benilla resolves the Guid on the exact arrival anchor. A
                    // retired/replaced target cannot emit through a reused GUID.
                    if let Some(target) = impact_guid(*target) {
                        let caster = impact_guid(*caster).unwrap_or(0);
                        missed_arrivals.push((caster, target, *spell, *code));
                    }
                }
            }
            // The one canonical presentation owner validates allocation and queues
            // the real driver's animation rung. It never changes health or aura data.
            if matches!(
                effect,
                C::Animation { .. } | C::PriorAnimation { .. } | C::Wound(_) | C::Defense { .. }
            ) {
                animations.push(effect);
            }
        }
        let facing = objects
            .mover()
            .or(objects.active_player())
            .and_then(|g| objects.object(g))
            .and_then(|r| r.pose())
            .map_or(0., |p| p.orientation);
        drop(objects);
        for (caster, target, spell, code) in missed_arrivals {
            session.emit_missile_miss(caster, target, spell, code);
        }
        for effect in animations {
            super::spell_fx::apply_animation(world, session, &effect);
        }
        if let Err(error) = audio.spell_sounds(&mut self.sound, ordered_sounds(sounds)) {
            let message = format!("{error:#}");
            if !self.failures.contains(&message) {
                self.failures.push(message);
            }
        }
        let model_result = audio.source_model_events_with_owners(
            model_events,
            |owner| self.model_live.contains(owner),
            dt,
        );
        self.model_live.clear();
        if let Err(error) = model_result {
            let message = format!("{error:#}");
            if !self.failures.contains(&message) {
                self.failures.push(message);
            }
        }
        let (eye, _) = world.camera_pose();
        let offset = self.shakes.evaluate(eye, facing, now as f32, false);
        world.apply_client_spell_shake(engine, offset)?;
        Ok(())
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"sound":self.sound.diagnostics(),"shakes":self.shakes.len(),"unbound":self.unbound,"failures":self.failures})
    }
}

fn kit_sound_phase(producer: &KitSoundProducer) -> i8 {
    match producer {
        KitSoundProducer::Cast => 1,
        KitSoundProducer::Go => 2,
        KitSoundProducer::Channel => 3,
        KitSoundProducer::Aura => 4,
    }
}
fn queue_sound(out: &mut Vec<((i8, u64), S)>, input: S, at: Option<u64>, session: &NativeSession) {
    let phase = if matches!(input, S::MoveOwner { .. } | S::Despawn { .. }) {
        -2
    } else {
        1
    };
    queue_phase_sound(out, input, at, phase, session);
}
fn queue_phase_sound(
    out: &mut Vec<((i8, u64), S)>,
    input: S,
    at: Option<u64>,
    phase: i8,
    session: &NativeSession,
) {
    let source = at.unwrap_or_else(|| match input {
        S::Play { at, .. }
        | S::Replay { at, .. }
        | S::Release { at, .. }
        | S::Rebuilt { at, .. } => at,
        S::MoveOwner { .. } | S::Despawn { .. } => 0,
        _ => session.spell_fx_stamp(),
    });
    out.push(((phase, source), input));
}

/// Sound messages retain producer phase, independently of FX's at=None tail.
/// Morph Play precedes the current display's Rebuilt/Replay even though its
/// HoldLoops stamp is fresh and therefore survives that old packet cut.
fn ordered_sounds(mut sounds: Vec<((i8, u64), S)>) -> impl Iterator<Item = S> {
    sounds.sort_by_key(|(order, _)| *order);
    sounds.into_iter().map(|(_, input)| input)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires installed read-only MPQs and WOW_NOSOUND=1; real looping kit source ownership"]
    fn installed_discrete_push_sound_wins_before_prior_arrival_and_keeps_its_real_cut_stamp() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let mut audio =
            ViewerAudio::open(&benilla_formats::wow_data().expect("installed data")).unwrap();
        let owner = Owner {
            guid: 7,
            allocation: 8,
        }
        .unbound();
        let play = |spell_id, at| S::Play {
            owner,
            spell_id,
            kit_sound: 3136,
            cast_hold: false,
            at,
            position: None,
        };
        for push_stamp in [10, 100] {
            let mut state = SpellSoundState::default();
            state.begin_frame();
            audio
                .spell_sounds(
                    &mut state,
                    ordered_sounds(vec![
                        ((0, 101), play(133, 101)),              // actual prior impact's producer
                        ((1, 20), S::Release { owner, at: 20 }), // current packet cut
                        ((-1, push_stamp), play(0, push_stamp)),
                    ]),
                )
                .unwrap();
            assert_eq!(
                state.diagnostics()["same_frame_plays"],
                1,
                "KitPush owns same-kit dedup ahead of arrival"
            );
            assert_eq!(
                state.diagnostics()["held_loops"],
                if push_stamp == 10 { 0 } else { 1 },
                "packet push has its old original stamp; predicted push has a fresh None stamp that survives that cut"
            );
            audio
                .spell_sounds(
                    &mut state,
                    [S::StopHold {
                        owner,
                        spell_id: Some(0),
                    }],
                )
                .unwrap();
            assert_eq!(
                state.diagnostics()["held_loops"],
                0,
                "actual held loop is the push's spell0, never the later arrival's133"
            );
            audio.clear_spell_sounds(&mut state);
        }
    }
    #[test]
    fn prior_arrival_sound_precedes_current_packet_cut_and_morph_despite_fresh_stamp() {
        let owner = (Owner {
            guid: 7,
            allocation: 8,
        })
        .unbound();
        let play = |spell_id, at| S::Play {
            owner,
            spell_id,
            kit_sound: 3136,
            cast_hold: false,
            at,
            position: None,
        };
        let produced =
            |producer, spell_id, at| ((kit_sound_phase(&producer), at), play(spell_id, at));
        let events: Vec<_> = ordered_sounds(vec![
            ((5, 101), play(3, 101)),
            (
                (1, 12),
                S::StopHold {
                    owner,
                    spell_id: Some(1),
                },
            ),
            produced(KitSoundProducer::Cast, 2, 11),
            produced(KitSoundProducer::Aura, 6, 9),
            produced(KitSoundProducer::Channel, 5, 8),
            produced(KitSoundProducer::Go, 4, 7),
            ((0, 100), play(1, 100)),
            ((6, 10), S::Rebuilt { owner, at: 10 }),
        ])
        .collect();
        assert!(matches!(
            events.as_slice(),
            [
                S::Play { spell_id: 1, .. },
                S::Play { spell_id: 2, .. },
                S::StopHold { .. },
                S::Play { spell_id: 4, .. },
                S::Play { spell_id: 5, .. },
                S::Play { spell_id: 6, .. },
                S::Play { spell_id: 3, .. },
                S::Rebuilt { .. }
            ]
        ));
    }
    #[test]
    #[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; source sound-channel bookkeeping"]
    fn installed_morph_sound_precedes_same_kit_display_replay_despite_its_fresh_stamp() {
        assert_eq!(
            std::env::var("WOW_NOSOUND").as_deref(),
            Ok("1"),
            "this fixture requires silent audio output"
        );
        let data = benilla_formats::wow_data().expect("installed WoW Data");
        let mut audio = ViewerAudio::open(&data).unwrap();
        let owner = (Owner {
            guid: 7,
            allocation: 8,
        })
        .unbound();
        let mut state = SpellSoundState::default();
        state.begin_frame();
        let kit = 3136; // actual Arcane Missiles loop, also used by the source fixture.
        let sounds = vec![
            ((6, 10), S::Rebuilt { owner, at: 10 }),
            (
                (5, 100),
                S::Play {
                    owner,
                    spell_id: 10,
                    kit_sound: kit,
                    cast_hold: false,
                    at: 100,
                    position: None,
                },
            ),
            (
                (6, 10),
                S::Replay {
                    owner,
                    spell_id: 11,
                    kit_sound: kit,
                    cast_hold: false,
                    at: 10,
                    position: None,
                },
            ),
        ];
        audio
            .spell_sounds(&mut state, ordered_sounds(sounds))
            .unwrap();
        assert_eq!(
            state.diagnostics()["same_frame_plays"],
            2,
            "morph's Play rings before Replay; sorting by numeric at would suppress it"
        );
        assert_eq!(state.diagnostics()["held_loops"], 1);
        audio.clear_spell_sounds(&mut state);
    }
    #[test]
    #[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; source arrival reader/sound producer bookkeeping"]
    fn installed_arrival_and_morph_ring_in_separate_frames_then_current_same_kit_deduplicates() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let mut audio =
            ViewerAudio::open(&benilla_formats::wow_data().expect("installed WoW Data")).unwrap();
        let owner = (Owner {
            guid: 7,
            allocation: 8,
        })
        .unbound();
        let kit = 3136;
        let play = |spell_id, at| S::Play {
            owner,
            spell_id,
            kit_sound: kit,
            cast_hold: false,
            at,
            position: None,
        };
        let mut state = SpellSoundState::default();
        state.begin_frame();
        audio
            .spell_sounds(&mut state, ordered_sounds(vec![((5, 100), play(3, 100))]))
            .unwrap();
        assert_eq!(
            state.diagnostics()["same_frame_plays"],
            1,
            "morph at the physical arrival frame rings once"
        );
        state.begin_frame();
        audio
            .spell_sounds(
                &mut state,
                ordered_sounds(vec![
                    ((5, 102), play(3, 102)),
                    ((1, 11), play(2, 11)),
                    ((0, 101), play(1, 101)),
                ]),
            )
            .unwrap();
        assert_eq!(
            state.diagnostics()["same_frame_plays"],
            1,
            "the next-frame arrival rings again, then current same-kit packet/morph are deduplicated"
        );
        assert_eq!(state.diagnostics()["held_loops"], 1);
        audio
            .spell_sounds(
                &mut state,
                ordered_sounds(vec![(
                    (1, 12),
                    S::StopHold {
                        owner,
                        spell_id: Some(1),
                    },
                )]),
            )
            .unwrap();
        assert_eq!(
            state.diagnostics()["held_loops"],
            0,
            "prior arrival rang before the current matching Fail/StopHold"
        );
        audio.clear_spell_sounds(&mut state);
    }
    #[test]
    #[ignore = "requires installed read-only WoW MPQs and WOW_NOSOUND=1; actual looping kit bookkeeping"]
    fn installed_channel_clear_and_replacement_follow_arrival_go_and_precede_aura_sound() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let mut audio =
            ViewerAudio::open(&benilla_formats::wow_data().expect("installed WoW Data")).unwrap();
        let owner = (Owner {
            guid: 7,
            allocation: 8,
        })
        .unbound();
        let play = |spell_id, kit_sound, cast_hold, at| S::Play {
            owner,
            spell_id,
            kit_sound,
            cast_hold,
            at,
            position: None,
        };
        for replacement in [false, true] {
            let mut state = SpellSoundState::default();
            state.begin_frame();
            audio
                .spell_sounds(&mut state, [play(133, 702, true, 1)])
                .unwrap();
            assert_eq!(state.diagnostics()["held_loops"], 1);
            state.begin_frame();
            let channel_phase = kit_sound_phase(&KitSoundProducer::Channel);
            let mut sounds = vec![
                (
                    (kit_sound_phase(&KitSoundProducer::Aura), 105),
                    play(701, 702, false, 105),
                ),
                (
                    (channel_phase, 103),
                    S::StopHold {
                        owner,
                        spell_id: (!replacement).then_some(133),
                    },
                ),
                (
                    (kit_sound_phase(&KitSoundProducer::Go), 5),
                    play(134, 3136, false, 5),
                ),
                ((0, 102), play(133, 3136, false, 102)),
            ];
            if replacement {
                sounds.push(((channel_phase, 104), play(300, 702, true, 104)));
            }
            audio
                .spell_sounds(&mut state, ordered_sounds(sounds))
                .unwrap();
            assert_eq!(
                state.diagnostics()["same_frame_plays"],
                2,
                "prior arrival owns the shared impact kit; the later same-kit GO and aura deduplicate"
            );
            assert_eq!(
                state.diagnostics()["held_loops"],
                if replacement { 2 } else { 1 },
                "clear stops the prior arrival's named loop before aura rings; replacement stops the old cast hold before the new channel rings"
            );
            audio.clear_spell_sounds(&mut state);
        }
    }
}
