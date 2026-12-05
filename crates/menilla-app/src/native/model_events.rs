//! Independent pinned631 model audio, shake and footprint readers on actual world entities.
use crate::{client::NativeSession, sound::ViewerAudio};
use benilla_protocol::EntityKind;
use menilla_assets::source_wmo_portal::{AudioEnvironmentFrame, UnitSurface};
use menilla_world::{
    presentation::actors::{ActorEntity, ActorModelAudioEvents, ActorModelFrame},
    runtime::{
        source_footfall::{Display, FootfallFrame, FootfallKind},
        source_model_shakes::{footfall_side, ModelEntityKind, ModelShakeEvent},
        source_surface_feedback::{FootPlant, FootprintSpec},
    },
    sound::{
        body_events::{BodyCue, BodyEventTables},
        SourceSoundEvent,
    },
    WorldView,
};
use myth::prelude::*;
use std::collections::BTreeMap;

mod water_splash;

struct Captured {
    actor: ActorEntity,
    mount: Option<NodeHandle>,
    audio: ActorModelAudioEvents,
    environment: Option<AudioEnvironmentFrame>,
}

pub(super) struct ActorAudioFrame {
    pub(super) actor: ActorEntity,
    pub(super) model: ActorModelFrame,
    pub(super) body_alive: Option<bool>,
}
pub(super) struct ModelEvents {
    tables: Option<BodyEventTables>,
    creature: super::creature_audio::CreatureAudio,
    water: water_splash::WaterSplashes,
    pending: Vec<Captured>,
    landings: Vec<super::hard_landing::Landing>,
    scene_models: BTreeMap<NodeHandle, String>,
    capture_mode: bool,
    markers: u64,
    cues: u64,
    failures: Vec<String>,
    #[cfg(test)]
    observed: BTreeMap<(NodeHandle, [u8; 4]), u64>,
}
impl ModelEvents {
    pub fn new(chain: &mut benilla_formats::Chain, capture_mode: bool) -> Self {
        let tables = BodyEventTables::load(chain);
        let failures = tables.failures.clone();
        for failure in &failures {
            log::warn!("model event catalog unavailable: {failure}");
        }
        Self {
            tables: Some(tables),
            creature: Default::default(),
            water: Default::default(),
            pending: vec![],
            landings: vec![],
            scene_models: BTreeMap::new(),
            capture_mode,
            markers: 0,
            cues: 0,
            failures,
            #[cfg(test)]
            observed: BTreeMap::new(),
        }
    }
    pub fn voices(&self) -> Option<&benilla_formats::CreatureVoiceCatalog> {
        self.tables.as_ref()?.voices.as_ref()
    }
    pub fn retain_creature_hold(
        &mut self,
        owner: menilla_world::effects::client::RenderOwner,
        spell: Option<u32>,
    ) {
        self.creature.retain_hold(owner, spell);
    }
    pub fn queue_creature(&mut self, event: super::creature_audio::CreaturePacket) {
        self.creature.queue(event);
    }
    /// Source fire_anim_events precedes EntityVisuals. Save the old pose's
    /// independent readers before a physical display flush destroys that pose.
    pub fn capture(&mut self, engine: &Engine, world: &WorldView, actors: &[ActorEntity]) {
        for &actor in actors {
            let audio = world.drain_client_actor_model_audio_events(actor.entity);
            if !audio.is_empty() {
                self.pending.push(Captured {
                    actor,
                    mount: None,
                    audio,
                    environment: world.client_actor_audio_environment(engine, actor.entity),
                });
            }
            if let Some((root, audio)) = world
                .drain_client_mount_model_audio_events(actor.entity)
                .filter(|(_, audio)| !audio.is_empty())
            {
                self.pending.push(Captured {
                    actor,
                    mount: Some(root),
                    audio,
                    environment: world.client_mount_audio_environment(engine, root),
                });
            }
        }
    }
    pub fn queue_landings(&mut self, landings: Vec<super::hard_landing::Landing>) {
        self.landings.extend(landings);
    }
    /// Source Present consumes immutable fired points but current NetEntity
    /// display/state. There is no current-GUID fallback for an old incarnation.
    pub fn frame(
        &mut self,
        engine: &Engine,
        world: &mut WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        consequences: &mut super::spell_fx_consequences::SpellConsequences,
        now: f64,
    ) -> anyhow::Result<()> {
        let actors = world.client_actor_entities();
        let frames: BTreeMap<_, _> = actors
            .iter()
            .filter_map(|actor| {
                let model = world.client_actor_model_frame(engine, actor.entity)?;
                let sample = ActorAudioFrame {
                    actor: *actor,
                    model,
                    body_alive: session.model_body_alive(world, *actor),
                };
                Some((actor.entity, sample))
            })
            .collect();
        let scene = world.client_actor_scene_handle();
        let mounts: BTreeMap<_, _> = frames
            .keys()
            .filter_map(|&entity| {
                world
                    .client_mount_model_frame(engine, entity)
                    .map(|frame| (entity, frame))
            })
            .collect();
        let key = |entity: NodeHandle| format!("unit:{scene:?}:{entity:?}");
        let mut model_live: Vec<_> = actors
            .iter()
            .map(|a| key(a.entity))
            .chain(mounts.values().map(|f| key(f.model.entity)))
            .collect();
        let mut model_sounds = vec![];
        let mut shakes = vec![];
        let mut footprints = vec![];
        // Keep the old placed-model namespace/book. Only source-driven actor
        // roots use the independent source scanner, never a second mixer event.
        let mut roots = None;
        for marker in world.take_model_events() {
            let roots = roots.get_or_insert_with(|| {
                frames
                    .values()
                    .map(|sample| &sample.model)
                    .chain(mounts.values().map(|mount| &mount.model))
                    .filter_map(|model| model.root.map(|root| (root, model)))
                    .collect::<BTreeMap<_, _>>()
            });
            let actor = roots.get(&marker.root).copied();
            if actor.is_some_and(|f| f.source_driven) {
                continue;
            }
            if marker.event.ident == *b"$SHK" {
                if let Some(f) = actor {
                    if matches!(f.kind, EntityKind::GameObject | EntityKind::DynamicObject) {
                        shakes.push(ModelShakeEvent {
                            kind: if f.kind == EntityKind::GameObject {
                                ModelEntityKind::GameObject
                            } else {
                                ModelEntityKind::DynamicObject
                            },
                            ident: marker.event.ident,
                            data: marker.event.data,
                            point: marker.world_position,
                            unit_position: f.origin,
                            display: None,
                            hover: false,
                            stealth: false,
                            ghost: false,
                        });
                    }
                }
            }
            let owner = self
                .scene_models
                .entry(marker.root)
                .or_insert_with(|| format!("viewer:{:?}", marker.root))
                .clone();
            model_sounds.push(SourceSoundEvent {
                owner,
                ident: marker.event.ident,
                kit: marker.event.data,
                position: marker.world_position.to_array(),
            });
        }
        self.scene_models
            .retain(|root, _| world.model_sound_owner_alive(*root));
        model_live.extend(self.scene_models.values().cloned());
        let mut cues: Vec<BodyCue> = vec![];
        for captured in std::mem::take(&mut self.pending) {
            let Some(rider) = frames.get(&captured.actor.entity).map(|sample| &sample.model) else {
                continue;
            };
            if rider.owner != captured.actor.owner {
                continue;
            }
            let mount = match captured.mount {
                Some(root) => {
                    let Some(mount) = mounts.get(&rider.entity).filter(|f| f.model.entity == root)
                    else {
                        continue;
                    };
                    Some(mount)
                }
                None => None,
            };
            let frame = mount.map_or(rider, |mount| &mount.model);
            #[cfg(test)]
            for event in captured
                .audio
                .sounds
                .iter()
                .chain(&captured.audio.vocals)
                .chain(&captured.audio.footsteps)
                .chain(&captured.audio.shakes)
            {
                *self
                    .observed
                    .entry((frame.entity, event.ident))
                    .or_default() += 1;
            }
            let point = |event: &menilla_world::runtime::actor_pose::CastAnimationEvent| {
                if mount.is_some() {
                    event.world_point.map_or(frame.origin, Vec3::from)
                } else {
                    world
                        .client_actor_model_event_point(engine, frame.entity, event)
                        .unwrap_or(frame.origin)
                }
            };
            for event in &captured.audio.sounds {
                self.markers += 1;
                model_sounds.push(SourceSoundEvent {
                    owner: key(frame.entity),
                    ident: event.ident,
                    kit: event.data,
                    position: point(event).to_array(),
                });
            }
            let Some(mut facts) = session.model_event_facts(world, captured.actor) else {
                continue;
            };
            // Visual ink belongs to the stepping body, while the print pool,
            // wire scale and suppression flags are always the root rider's.
            let (footprint_local, footprint_scale) = (facts.is_self, facts.scale);
            if let Some(mount) = mount {
                // Collision and foley are the stepping child's. Hover,
                // stealth and ghost still belong to the root rider.
                facts.scale = mount.display_scale;
                facts.native_display = frame.display;
                facts.foley_material = None;
                // The child carries neither SelfPlayer nor emote/hold state.
                facts.is_self = false;
                facts.emote_state = 0;
                facts.strike_sound = None;
            } else if captured.actor.retiring {
                facts.strike_sound = frame.owner.and_then(|o| {
                    self.creature
                        .retained_strike(session, o.at_entity(frame.entity))
                });
            }
            self.creature.model_events(
                engine,
                world,
                session,
                audio,
                frame,
                captured.mount.map(|_| rider.entity),
                facts,
                self.tables.as_ref().and_then(|t| t.voices.as_ref()),
                &captured.audio.vocals,
                now,
            );
            let unit = matches!(frame.kind, EntityKind::Unit | EntityKind::Player);
            if unit {
                for event in &captured.audio.shakes {
                    let display = rider.display.map(|id| menilla_assets::UnitDisplayFacts {
                        display_id: id,
                        base_alpha: 1.,
                        footstep_shake: session.catalogs.creatures.footstep_shake(id),
                        death_thud_shake: session.catalogs.creatures.death_thud_shake(id),
                    });
                    shakes.push(ModelShakeEvent {
                        kind: if frame.kind == EntityKind::Player {
                            ModelEntityKind::Player
                        } else {
                            ModelEntityKind::Unit
                        },
                        ident: event.ident,
                        data: event.data,
                        point: point(event),
                        unit_position: frame.origin,
                        display,
                        hover: frame.movement_flags & 0x4000_0000 != 0,
                        stealth: facts.stealth,
                        ghost: facts.ghost,
                    });
                }
            }
            let Some(tables) = self.tables.as_ref().filter(|_| unit) else {
                continue;
            };
            let mut death_thuds = captured
                .audio
                .shakes
                .iter()
                .filter(|event| event.ident == *b"$DTH")
                .peekable();
            if captured.audio.footplants.is_empty()
                && captured.audio.footsteps.is_empty()
                && death_thuds.peek().is_none()
            {
                continue;
            }
            // The unit's real pre-visuals room/underfoot cache survives its fired
            // event. Unknown is silence for terrain, never the camera/ADT retry.
            let environment = captured
                .environment
                .unwrap_or_else(|| AudioEnvironmentFrame {
                    feet_absolute_render: (frame.origin
                        + menilla_assets::wow_to_myth(world.origin_wow()))
                    .to_array(),
                    unit_surface: UnitSurface::Unknown,
                    unit_water_depth: None,
                    listener_interior: None,
                    area_interior: None,
                });
            let terrain = tables.terrain(
                environment,
                world.client_ground_effect_at(environment.feet_absolute_render.into()),
            );
            if !captured.audio.footplants.is_empty()
                && terrain.is_some_and(|id| tables.terrain_leaves_footprints(id))
            {
                let ink = frame.display.and_then(|id| session.catalogs.creatures.footprint(id));
                if let (Some(ink), Some(yaw)) = (ink, world.client_footprint_yaw(engine, frame.entity)) {
                    let spec = FootprintSpec {
                        texture_id: ink.texture_id,
                        length: ink.length,
                        width: ink.width,
                    };
                    footprints.extend(captured.audio.footplants.iter().filter_map(|event| {
                        Some(FootPlant {
                            local: footprint_local,
                            point: point(event),
                            yaw,
                            scale: footprint_scale,
                            spec,
                            side: footfall_side(&event.ident)?,
                            admitted: true,
                            hover: rider.movement_flags & 0x4000_0000 != 0,
                            stealth: facts.stealth,
                            ghost: facts.ghost,
                        })
                    }));
                }
            }
            if !captured.audio.footsteps.is_empty() {
                let read_display = |id: Option<u32>| {
                    id.zip(tables.voices.as_ref())
                        .map(|(id, voices)| Display::read(id, &session.catalogs.creatures, voices))
                        .unwrap_or_default()
                };
                let native_display = facts.native_display.or(frame.display);
                let current = read_display(frame.display);
                let native = if native_display == frame.display {
                    current
                } else {
                    read_display(native_display)
                };
                for event in &captured.audio.footsteps {
                    self.markers += 1;
                    cues.extend(tables.footsteps(
                        FootfallFrame {
                            kind: if frame.kind == EntityKind::Player {
                                FootfallKind::Player
                            } else {
                                FootfallKind::Creature
                            },
                            display_id: frame.display.unwrap_or(0),
                            native_display_id: native_display.unwrap_or(0),
                            scale: facts.scale,
                            origin: frame.origin.to_array(),
                            point: point(event).to_array(),
                            foley_material: facts.foley_material,
                            environment,
                            hover: frame.movement_flags & 0x4000_0000 != 0,
                            stealth: facts.stealth,
                            ghost: facts.ghost,
                        },
                        current,
                        native,
                        terrain,
                    ));
                }
            }
            for _event in death_thuds {
                self.markers += 1;
                if let Some(cue) = tables.death_thud(
                    frame
                        .display
                        .and_then(|d| session.catalogs.creatures.size_class(d)),
                    terrain,
                    environment.unit_water_depth,
                    frame.origin.to_array(),
                ) {
                    cues.push(cue);
                }
            }
        }
        for landing in std::mem::take(&mut self.landings) {
            let Some(entity) = landing.owner.entity else {
                continue;
            };
            let Some(frame) = frames
                .get(&entity)
                .map(|sample| &sample.model)
                .filter(|f| f.owner == Some(landing.owner.logical()))
            else {
                continue;
            };
            if let Some(cue) = self.tables.as_ref().and_then(|t| {
                t.hard_landing(frame.display, landing.descent, frame.origin.to_array())
            }) {
                cues.push(cue);
            }
        }
        for cue in cues {
            match audio.body_cue(cue) {
                Ok(Some(_)) => self.cues += 1,
                Ok(None) => {}
                Err(error) => {
                    let text = format!("body event kit {}: {error:#}", cue.kit);
                    if !self.failures.contains(&text) {
                        self.failures.push(text);
                    }
                }
            }
        }
        self.creature.frame(
            engine,
            world,
            session,
            audio,
            self.tables.as_ref().and_then(|t| t.voices.as_ref()),
            &frames,
        );
        self.water.frame(
            world,
            session,
            audio,
            &actors,
            &frames,
            &mut self.cues,
            &mut self.failures,
        );
        world.present_client_footprints(engine, footprints, now as f32)?;
        consequences.model_reader(
            model_sounds,
            model_live,
            if self.capture_mode { vec![] } else { shakes },
        );
        Ok(())
    }
    /// Source world_hold rejects transient plays at the gate. A later uncovered
    /// frame cannot replay the held frame's old model/packet/landing markers.
    pub fn discard_held_events(&mut self) {
        self.pending.clear();
        self.landings.clear();
        self.creature.discard_held_events();
    }
    pub fn clear(&mut self) {
        self.creature.clear();
        self.water.clear();
        self.pending.clear();
        self.landings.clear();
        self.scene_models.clear();
        #[cfg(test)]
        self.observed.clear();
    }
    #[cfg(test)]
    pub fn authored_marker_count(&self, entity: NodeHandle, ident: [u8; 4]) -> u64 {
        self.observed.get(&(entity, ident)).copied().unwrap_or(0)
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"pending":self.pending.len(),"pending_landings":self.landings.len(),"markers":self.markers,"played_cues":self.cues,"creature":self.creature.diagnostics(),"failures":self.failures})
    }
}
