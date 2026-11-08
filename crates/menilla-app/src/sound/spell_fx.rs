//! Pinned631 sound/{spell,missile}.rs over the existing MPQ/Kira output.
//! Source effect and packet identities are supplied by the caller, never inferred from audio.
use super::{Bus, ViewerAudio, VoiceId};
use anyhow::Result;
#[cfg(test)]
use menilla_world::effects::client::Owner;
use menilla_world::effects::client::RenderOwner;
use myth::prelude::Vec3;
use std::{collections::BTreeMap, time::Duration};

const KIT_STOP_FADE: Duration = Duration::from_millis(150);
const AREA_STOP_FADE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug)]
pub(crate) enum SpellSoundInput {
    Play {
        owner: RenderOwner,
        spell_id: u32,
        kit_sound: u32,
        cast_hold: bool,
        at: u64,
        position: Option<Vec3>,
    },
    Replay {
        owner: RenderOwner,
        spell_id: u32,
        kit_sound: u32,
        cast_hold: bool,
        at: u64,
        position: Option<Vec3>,
    },
    PlayAt {
        pos: Vec3,
        kit_sound: u32,
    },
    StopHold {
        owner: RenderOwner,
        spell_id: Option<u32>,
    },
    StopKit {
        owner: RenderOwner,
        kit_sound: u32,
    },
    StopArea {
        owner: RenderOwner,
    },
    Rebuilt {
        owner: RenderOwner,
        at: u64,
    },
    Release {
        owner: RenderOwner,
        at: u64,
    },
    MoveOwner {
        owner: RenderOwner,
        pos: Vec3,
    },
    Despawn {
        owner: RenderOwner,
    },
    MissileStart {
        missile: u64,
        kit_sound: u32,
        pos: Vec3,
    },
    MissileMove {
        missile: u64,
        pos: Vec3,
    },
    MissileStop {
        missile: u64,
    },
}

#[derive(Clone, Copy)]
struct Hold {
    spell: u32,
    kit: u32,
    cast_hold: bool,
    at: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Unit(RenderOwner),
    Missile(u64),
}
struct Channel {
    source: Source,
    kit: u32,
    voice: VoiceId,
}

/// The source HoldLoops book and actual source-tagged output channels.
/// One unit may sound multiple spells; every channel of a kit stops together.
#[derive(Default)]
pub(crate) struct SpellSoundState {
    holds: BTreeMap<RenderOwner, Vec<Hold>>,
    played_now: Vec<(RenderOwner, u32)>,
    channels: Vec<Channel>,
}
impl SpellSoundState {
    /// Exactly once before all producers of one source presentation frame.
    pub(crate) fn begin_frame(&mut self) {
        self.played_now.clear();
    }

    fn rang(&mut self, owner: RenderOwner, hold: Hold) {
        let holds = self.holds.entry(owner).or_default();
        holds.retain(|old| old.kit != hold.kit);
        holds.push(hold);
    }

    fn take(&mut self, owner: RenderOwner, mut gone: impl FnMut(&Hold) -> bool) -> Vec<u32> {
        let Some(holds) = self.holds.get_mut(&owner) else {
            return Vec::new();
        };
        let mut kits = Vec::new();
        holds.retain(|hold| {
            let stop = gone(hold);
            if stop {
                kits.push(hold.kit);
            }
            !stop
        });
        if holds.is_empty() {
            self.holds.remove(&owner);
        }
        kits
    }

    fn stop_hold(&mut self, owner: RenderOwner, spell: Option<u32>) -> Vec<u32> {
        self.take(owner, |hold| {
            spell.map_or(hold.cast_hold, |spell| spell == hold.spell)
        })
    }

    pub(crate) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"held_units":self.holds.len(),
            "held_loops":self.holds.values().map(Vec::len).sum::<usize>(),
            "tagged_channels":self.channels.len(),"same_frame_plays":self.played_now.len()})
    }
}

impl ViewerAudio {
    /// Consume edges in their actual source order. A failed file does not suppress later edges.
    pub(crate) fn spell_sounds(
        &mut self,
        state: &mut SpellSoundState,
        inputs: impl IntoIterator<Item = SpellSoundInput>,
    ) -> Result<()> {
        state
            .channels
            .retain(|channel| self.engine.is_playing(channel.voice));
        let mut failure = None;
        for input in inputs {
            if let Err(error) = self.spell_sound(state, input) {
                failure = Some(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn spell_sound(&mut self, state: &mut SpellSoundState, input: SpellSoundInput) -> Result<()> {
        use SpellSoundInput::*;
        let play = match input {
            StopHold { owner, spell_id } => {
                for kit in state.stop_hold(owner, spell_id) {
                    self.stop_spell_kit(state, owner, kit);
                }
                None
            }
            StopKit { owner, kit_sound } => {
                state.take(owner, |hold| hold.kit == kit_sound);
                self.stop_spell_kit(state, owner, kit_sound);
                None
            }
            StopArea { owner } => {
                state.holds.remove(&owner);
                state.channels.retain(|channel| {
                    if channel.source == Source::Unit(owner) {
                        self.source_stop_voice(channel.voice, AREA_STOP_FADE);
                        false
                    } else {
                        true
                    }
                });
                None
            }
            Rebuilt { owner, at } | Release { owner, at } => {
                for kit in state.take(owner, |hold| hold.at < at) {
                    self.stop_spell_kit(state, owner, kit);
                }
                None
            }
            Play {
                owner,
                spell_id,
                kit_sound,
                cast_hold,
                at,
                position,
            } => {
                if state.played_now.contains(&(owner, kit_sound)) {
                    return Ok(());
                }
                Some((owner, spell_id, kit_sound, cast_hold, at, position))
            }
            Replay {
                owner,
                spell_id,
                kit_sound,
                cast_hold,
                at,
                position,
            } => {
                state.take(owner, |hold| hold.kit == kit_sound);
                self.stop_spell_kit(state, owner, kit_sound);
                Some((owner, spell_id, kit_sound, cast_hold, at, position))
            }
            PlayAt { pos, kit_sound } => {
                self.play_kit_lane(kit_sound, Bus::Sfx, Some(pos.to_array()), false, false)?;
                None
            }
            MoveOwner { owner, pos } => {
                self.move_spell_source(state, Source::Unit(owner), pos);
                None
            }
            Despawn { owner } => {
                state.holds.remove(&owner);
                self.stop_spell_source(state, Source::Unit(owner));
                None
            }
            MissileStart {
                missile,
                kit_sound,
                pos,
            } => {
                if let Some(voice) =
                    self.play_kit_lane(kit_sound, Bus::Sfx, Some(pos.to_array()), true, false)?
                {
                    state.channels.push(Channel {
                        source: Source::Missile(missile),
                        kit: kit_sound,
                        voice,
                    });
                }
                None
            }
            MissileMove { missile, pos } => {
                self.move_spell_source(state, Source::Missile(missile), pos);
                None
            }
            MissileStop { missile } => {
                self.stop_spell_source(state, Source::Missile(missile));
                None
            }
        };
        if let Some((owner, spell_id, kit_sound, cast_hold, at, position)) = play {
            state.played_now.push((owner, kit_sound));
            let looping = self
                .catalog
                .get(kit_sound)
                .is_some_and(|kit| kit.flags & benilla_formats::sound_kit_flags::LOOPING != 0);
            let voice = self.play_kit_lane(
                kit_sound,
                Bus::Sfx,
                position.map(|pos| pos.to_array()),
                false,
                false,
            )?;
            if looping {
                // A cull/concurrency gate is Ok(None), still a completed source attempt.
                state.rang(
                    owner,
                    Hold {
                        spell: spell_id,
                        kit: kit_sound,
                        cast_hold,
                        at,
                    },
                );
                if let Some(voice) = voice {
                    state.channels.push(Channel {
                        source: Source::Unit(owner),
                        kit: kit_sound,
                        voice,
                    });
                }
            }
        }
        Ok(())
    }

    fn stop_spell_kit(&mut self, state: &mut SpellSoundState, owner: RenderOwner, kit: u32) {
        state.channels.retain(|channel| {
            if channel.source == Source::Unit(owner) && channel.kit == kit {
                self.source_stop_voice(channel.voice, KIT_STOP_FADE);
                false
            } else {
                true
            }
        });
    }

    fn stop_spell_source(&mut self, state: &mut SpellSoundState, source: Source) {
        state.channels.retain(|channel| {
            if channel.source == source {
                self.source_stop_voice(channel.voice, Duration::from_millis(15)); // source force-stop's 15 ms de-click
                false
            } else {
                true
            }
        });
    }

    fn move_spell_source(&mut self, state: &mut SpellSoundState, source: Source, pos: Vec3) {
        state.channels.retain(|channel| {
            if channel.source != source {
                return self.engine.is_playing(channel.voice);
            }
            if self.catalog.get(channel.kit).is_some_and(|kit| {
                kit.distance_cutoff > 0.
                    && pos.distance_squared(self.listener) >= kit.distance_cutoff.powi(2)
            }) {
                self.source_stop_voice(channel.voice, Duration::from_millis(15));
                return false;
            }
            self.source_set_position(channel.voice, pos.to_array());
            self.engine.is_playing(channel.voice)
        });
    }

    /// World/socket teardown's source-channel reaper. One-shots already rung keep their lifetime.
    pub(crate) fn clear_spell_sounds(&mut self, state: &mut SpellSoundState) {
        for channel in state.channels.drain(..) {
            self.source_stop_voice(channel.voice, Duration::from_millis(15));
        }
        state.holds.clear();
        state.played_now.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const UNIT: RenderOwner = (Owner {
        guid: 7,
        allocation: 1,
    })
    .unbound();
    fn hold(spell: u32, kit: u32, cast_hold: bool, at: u64) -> Hold {
        Hold {
            spell,
            kit,
            cast_hold,
            at,
        }
    }

    #[test]
    fn replacing_cast_spares_aura_loops_and_stops_every_kit_of_the_named_spell() {
        let mut state = SpellSoundState::default();
        state.rang(UNIT, hold(1459, 10, false, 1));
        state.rang(UNIT, hold(133, 20, true, 2));
        state.rang(UNIT, hold(133, 21, true, 3));
        assert_eq!(state.stop_hold(UNIT, Some(133)), [20, 21]);
        assert_eq!(
            state.holds[&UNIT].iter().map(|h| h.kit).collect::<Vec<_>>(),
            [10]
        );
        state.rang(UNIT, hold(5143, 30, true, 4));
        assert_eq!(state.stop_hold(UNIT, None), [30]);
        assert!(state.stop_hold(UNIT, None).is_empty());
        assert_eq!(state.stop_hold(UNIT, Some(1459)), [10]);
    }

    #[test]
    fn exact_entity_release_never_stops_the_reactivated_same_allocation_sound() {
        let mut scene = myth::prelude::Scene::new();
        let old = UNIT.logical().at_entity(scene.create_node());
        let new = UNIT.logical().at_entity(scene.create_node());
        let mut state = SpellSoundState::default();
        state.rang(old, hold(133, 20, true, 1));
        state.rang(new, hold(133, 21, true, 1));
        assert_eq!(state.take(old, |_| true), [20]);
        assert_eq!(state.stop_hold(new, Some(133)), [21]);
    }
    #[test]
    fn display_release_takes_only_older_loops_and_a_reused_guid_does_not_share_sound_ownership() {
        let mut state = SpellSoundState::default();
        let replacement = (Owner {
            allocation: 2,
            ..UNIT.logical()
        })
        .unbound();
        state.rang(UNIT, hold(1459, 10, false, 1));
        state.rang(UNIT, hold(133, 20, true, 3));
        state.rang(replacement, hold(5143, 30, true, 1));
        assert_eq!(state.take(UNIT, |h| h.at < 2), [10]);
        assert_eq!(state.stop_hold(replacement, None), [30]);
        assert_eq!(state.stop_hold(UNIT, None), [20]);
    }
}
