//! Actual sound, animation and camera presentation of source kit/arrival edges.
use crate::{
    client::NativeSession,
    sound::{
        spell_fx::{SpellSoundInput as S, SpellSoundState},
        ViewerAudio,
    },
};
use anyhow::Result;
use menilla_world::{
    effects::client::{Consequence as C, Owner},
    runtime::source_camera_shake::CameraShakes,
    WorldView,
};
use myth::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default)]
pub(super) struct SpellConsequences {
    sound: SpellSoundState,
    shakes: CameraShakes,
    owners: BTreeSet<Owner>,
    area_owners: BTreeSet<Owner>,
    unbound: Vec<String>,
    failures: Vec<String>,
    scene_models: BTreeMap<NodeHandle, String>,
}
impl SpellConsequences {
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
        self.scene_models.clear();
        self.shakes.clear();
        self.owners.clear();
        self.area_owners.clear();
    }
    pub(super) fn frame(
        &mut self,
        engine: &mut Engine,
        world: &mut WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        combat_text: &mut super::combat_text::CombatTextBindings,
        effects: Vec<C>,
        now: f64,
        dt: f32,
    ) -> Result<()> {
        self.sound.begin_frame();
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        let objects = session.objects();
        let position = |owner: Owner| {
            objects
                .object(owner.guid)
                .filter(|r| r.allocation == owner.allocation)?
                .pose()
                .map(|p| menilla_assets::wow_to_myth(p.position) - origin)
        };
        let areas: BTreeSet<_> = objects
            .objects()
            .filter(|(_, r)| {
                matches!(
                    &r.body,
                    menilla_session::world::ObjectBody::World {
                        kind: benilla_protocol::EntityKind::DynamicObject,
                        ..
                    }
                )
            })
            .map(|(guid, r)| Owner {
                guid,
                allocation: r.allocation,
            })
            .collect();
        let live: BTreeSet<_> = objects
            .objects()
            .filter(|(guid, r)| {
                r.is_unit()
                    || areas.contains(&Owner {
                        guid: *guid,
                        allocation: r.allocation,
                    })
            })
            .map(|(guid, r)| Owner {
                guid,
                allocation: r.allocation,
            })
            .collect();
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
        let mut animations = Vec::new();
        let mut model_events = Vec::new();
        let mut model_live = Vec::new();
        for marker in world.take_model_events() {
            let owner = self
                .scene_models
                .entry(marker.root)
                .or_insert_with(|| format!("viewer:{:?}", marker.root))
                .clone();
            model_events.push(menilla_world::sound::SourceSoundEvent {
                owner,
                ident: marker.event.ident,
                kit: marker.event.data,
                position: marker.world_position.to_array(),
            });
        }
        self.scene_models
            .retain(|root, _| world.model_sound_owner_alive(*root));
        model_live.extend(self.scene_models.values().cloned());

        for effect in effects {
            match &effect {
                C::ModelSoundEvent {
                    serial,
                    ident,
                    kit,
                    position,
                } => model_events.push(menilla_world::sound::SourceSoundEvent {
                    owner: format!("client-effect:{serial}"),
                    ident: *ident,
                    kit: *kit,
                    position: position.to_array(),
                }),
                C::ModelOwners(owners) => model_live.extend(
                    owners
                        .iter()
                        .map(|serial| format!("client-effect:{serial}")),
                ),
                C::KitSound {
                    owner,
                    spell,
                    kit,
                    hold,
                    at,
                } => queue_sound(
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
                    session,
                ),
                C::ReplaySound {
                    owner,
                    spell,
                    kit,
                    hold,
                    at,
                } => queue_sound(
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
                C::StopKitSound { owner, kit, at } => queue_sound(
                    &mut sounds,
                    S::StopKit {
                        owner: *owner,
                        kit_sound: *kit,
                    },
                    *at,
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
                C::Animation { .. } | C::Wound(_) | C::Defense { .. } => {}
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
                } => combat_text.miss(session, *caster, *target, *spell, *code),
            }
            // The one canonical presentation owner validates allocation and queues
            // the real driver's animation rung. It never changes health or aura data.
            if matches!(
                effect,
                C::Animation { .. } | C::Wound(_) | C::Defense { .. }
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
        for effect in animations {
            session.spell_fx_consequence(&effect);
        }
        sounds.sort_by_key(|(at, _)| *at);
        if let Err(error) =
            audio.spell_sounds(&mut self.sound, sounds.into_iter().map(|(_, input)| input))
        {
            let message = format!("{error:#}");
            if !self.failures.contains(&message) {
                self.failures.push(message);
            }
        }
        if let Err(error) = audio.source_model_events(model_events, &model_live, dt) {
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

fn queue_sound(out: &mut Vec<(u64, S)>, input: S, at: Option<u64>, session: &NativeSession) {
    let source = at.unwrap_or_else(|| match input {
        S::Play { at, .. }
        | S::Replay { at, .. }
        | S::Release { at, .. }
        | S::Rebuilt { at, .. } => at,
        S::MoveOwner { .. } | S::Despawn { .. } => 0,
        _ => session.spell_fx_stamp(),
    });
    out.push((source, input));
}
