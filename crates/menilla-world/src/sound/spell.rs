//! Pinned benilla 03b99f4 `benilla-app/src/sound/spell.rs` routing and hold ownership.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The host supplies actual unit identities, sampled positions and event order, never a cast clock.
use anyhow::Result;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub enum SpellKitSound {
    Play {
        entity: u64,
        spell_id: u32,
        kit_sound: u32,
        position: Option<[f32; 3]>,
    },
    PlayAt {
        pos: [f32; 3],
        kit_sound: u32,
    },
    StopHold {
        entity: u64,
        spell_id: Option<u32>,
    },
    StopKit {
        entity: u64,
        kit_sound: u32,
    },
}

pub trait Output {
    fn kit_looping(&self, kit: u32) -> bool;
    /// `Ok(false)` is an ordinary cull/concurrency gate, still an accepted source attempt.
    fn play(&mut self, kit: u32, position: Option<[f32; 3]>, source: Option<u64>) -> Result<bool>;
    /// Stop every channel tagged with this source AND kit, sparing unrelated channels.
    fn stop_source_kit(&mut self, source: u64, kit: u32);
}

#[derive(Default)]
pub struct SpellSoundRouter {
    hold_loops: HashMap<u64, (u32, u32)>,
    played_now: Vec<(u64, u32)>,
    plays: u64,
    deduplicated: u64,
    stop_holds: u64,
    stop_kits: u64,
}
impl SpellSoundRouter {
    /// Once per source presentation frame, before ANY producers route that frame's events.
    pub fn begin_frame(&mut self) {
        self.played_now.clear();
    }
    /// The source-channel despawn reaper owns the actual channel stops.
    pub fn despawn(&mut self, entity: u64) {
        self.hold_loops.remove(&entity);
    }
    pub fn clear(&mut self) {
        self.hold_loops.clear();
        self.played_now.clear();
    }
    pub fn route(
        &mut self,
        events: impl IntoIterator<Item = SpellKitSound>,
        output: &mut impl Output,
    ) -> Result<()> {
        let mut failure = None;
        for event in events {
            match event {
                SpellKitSound::Play {
                    entity,
                    spell_id,
                    kit_sound,
                    position,
                } => {
                    if self.played_now.contains(&(entity, kit_sound)) {
                        self.deduplicated += 1;
                        continue;
                    }
                    self.played_now.push((entity, kit_sound));
                    let looping = output.kit_looping(kit_sound);
                    self.plays += 1;
                    match output.play(kit_sound, position, looping.then_some(entity)) {
                        // Pinned route_spell_kit_sounds matches Ok(_), including an ordinary gate.
                        Ok(_) if looping => {
                            self.hold_loops.insert(entity, (spell_id, kit_sound));
                        }
                        Ok(_) => {}
                        Err(error) => failure = Some(error),
                    }
                }
                SpellKitSound::PlayAt { pos, kit_sound } => {
                    self.plays += 1;
                    if let Err(error) = output.play(kit_sound, Some(pos), None) {
                        failure = Some(error);
                    }
                }
                SpellKitSound::StopHold { entity, spell_id } => {
                    if let Some(&(held, kit)) = self.hold_loops.get(&entity) {
                        if spell_id.is_none_or(|spell| spell == held) {
                            self.hold_loops.remove(&entity);
                            self.stop_holds += 1;
                            output.stop_source_kit(entity, kit);
                        }
                    }
                }
                SpellKitSound::StopKit { entity, kit_sound } => {
                    if self
                        .hold_loops
                        .get(&entity)
                        .is_some_and(|&(_, kit)| kit == kit_sound)
                    {
                        self.hold_loops.remove(&entity);
                    }
                    self.stop_kits += 1;
                    output.stop_source_kit(entity, kit_sound);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"held_units":self.hold_loops.len(),"play_attempts":self.plays,"same_frame_duplicates":self.deduplicated,"stop_holds":self.stop_holds,"stop_kits":self.stop_kits})
    }
}

/// Source aura watcher: first occupied spell per unit, removals before additions; refreshing
/// an existing spell does not replay it. Facts arrive in the host's actual source-slot order.
/// Ports `benilla-app/src/creature_anim/spell_visual.rs::arm_aura_state_fx`'s sound edges.
#[derive(Clone, Copy, Debug)]
pub struct AuraSound {
    pub entity: u64,
    pub spell_id: u32,
    pub kit_sound: u32,
    pub position: Option<[f32; 3]>,
}
#[derive(Default)]
pub struct AuraSounds {
    armed: Vec<AuraSound>,
}
impl AuraSounds {
    pub fn clear(&mut self) {
        self.armed.clear();
    }
    pub fn sync(&mut self, facts: impl IntoIterator<Item = AuraSound>) -> Vec<SpellKitSound> {
        let mut current: Vec<AuraSound> = Vec::new();
        for fact in facts {
            if !current
                .iter()
                .any(|a| a.entity == fact.entity && a.spell_id == fact.spell_id)
            {
                current.push(fact);
            }
        }
        let mut events = Vec::new();
        for old in &self.armed {
            if !current
                .iter()
                .any(|a| a.entity == old.entity && a.spell_id == old.spell_id)
            {
                events.push(SpellKitSound::StopKit {
                    entity: old.entity,
                    kit_sound: old.kit_sound,
                });
            }
        }
        for new in &current {
            if !self
                .armed
                .iter()
                .any(|a| a.entity == new.entity && a.spell_id == new.spell_id)
            {
                events.push(SpellKitSound::Play {
                    entity: new.entity,
                    spell_id: new.spell_id,
                    kit_sound: new.kit_sound,
                    position: new.position,
                });
            }
        }
        self.armed = current;
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Device {
        channels: Vec<(u32, Option<u64>)>,
        stopped: Vec<(u64, u32)>,
    }
    impl Output for Device {
        fn kit_looping(&self, kit: u32) -> bool {
            kit == 2 || kit == 3 || kit == 4
        }
        fn play(&mut self, kit: u32, _: Option<[f32; 3]>, source: Option<u64>) -> Result<bool> {
            anyhow::ensure!(kit != 4, "fixture open failure");
            self.channels.push((kit, source));
            Ok(true)
        }
        fn stop_source_kit(&mut self, source: u64, kit: u32) {
            self.stopped.push((source, kit));
            self.channels.retain(|c| *c != (kit, Some(source)));
        }
    }
    fn play(spell: u32, kit: u32) -> SpellKitSound {
        SpellKitSound::Play {
            entity: 7,
            spell_id: spell,
            kit_sound: kit,
            position: Some([1., 2., 3.]),
        }
    }
    #[test]
    fn source_hold_stops_are_spell_and_kit_scoped_but_plain_tails_are_unowned() {
        let (mut route, mut out) = (SpellSoundRouter::default(), Device::default());
        route.begin_frame();
        route
            .route([play(10, 1), play(10, 1), play(10, 2)], &mut out)
            .unwrap();
        assert_eq!(out.channels, [(1, None), (2, Some(7))]);
        route
            .route(
                [SpellKitSound::StopHold {
                    entity: 7,
                    spell_id: Some(99),
                }],
                &mut out,
            )
            .unwrap();
        assert!(out.stopped.is_empty());
        assert!(route.route([play(99, 4)], &mut out).is_err());
        route
            .route(
                [SpellKitSound::StopKit {
                    entity: 7,
                    kit_sound: 1,
                }],
                &mut out,
            )
            .unwrap();
        assert_eq!(out.channels, [(1, None), (2, Some(7))]);
        route
            .route(
                [SpellKitSound::StopHold {
                    entity: 7,
                    spell_id: Some(10),
                }],
                &mut out,
            )
            .unwrap();
        assert_eq!(out.channels, [(1, None)]);
        route.begin_frame();
        route
            .route(
                [
                    play(10, 1),
                    play(20, 3),
                    SpellKitSound::StopKit {
                        entity: 7,
                        kit_sound: 2,
                    },
                    SpellKitSound::StopHold {
                        entity: 7,
                        spell_id: None,
                    },
                ],
                &mut out,
            )
            .unwrap();
        assert_eq!(out.channels, [(1, None), (1, None)]);
        route
            .route(
                [
                    SpellKitSound::PlayAt {
                        pos: [0.; 3],
                        kit_sound: 1,
                    },
                    SpellKitSound::PlayAt {
                        pos: [0.; 3],
                        kit_sound: 1,
                    },
                ],
                &mut out,
            )
            .unwrap();
        assert_eq!(out.channels.len(), 4); // PlayAt never shares the unit/frame dedup gate.
    }
    #[test]
    fn aura_refresh_is_quiet_and_removal_stops_only_its_kit_before_new_adds() {
        let mut a = AuraSounds::default();
        let fact = AuraSound {
            entity: 7,
            spell_id: 10,
            kit_sound: 2,
            position: None,
        };
        assert_eq!(a.sync([fact, fact]).len(), 1);
        assert!(a.sync([fact]).is_empty());
        let events = a.sync([AuraSound {
            spell_id: 20,
            kit_sound: 3,
            ..fact
        }]);
        assert!(matches!(
            events.as_slice(),
            [
                SpellKitSound::StopKit {
                    entity: 7,
                    kit_sound: 2
                },
                SpellKitSound::Play {
                    entity: 7,
                    spell_id: 20,
                    kit_sound: 3,
                    ..
                }
            ]
        ));
    }
}
