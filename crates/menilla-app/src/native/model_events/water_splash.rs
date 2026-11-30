//! Pinned Benilla sound/water.rs: one positioned splash on either depth crossing.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    client::NativeSession,
    sound::{
        source_channels::{SourcePlay, SourceSoundOwner},
        ViewerAudio,
    },
};
use benilla_protocol::EntityKind;
use menilla_audio::Bus;
use menilla_world::{
    effects::client::Owner,
    presentation::actors::ActorEntity,
    runtime::source_footfall::Display,
    WorldView,
};
use myth::prelude::{NodeHandle, Vec3};
use std::collections::BTreeMap;

/// The pinned source uses the Medium row while its size selector is untraced.
const SPLASH_KIT: u32 = 1096;

#[derive(Clone, Copy, PartialEq)]
struct WaterPose {
    owner: Owner,
    body: Option<NodeHandle>,
    feet: Vec3,
    height: f32,
}

struct Sample {
    pose: WaterPose,
    wet: bool,
}

#[derive(Default)]
pub(super) struct WaterSplashes {
    samples: BTreeMap<SourceSoundOwner, Sample>,
}

impl WaterSplashes {
    fn observe(
        &mut self,
        source: SourceSoundOwner,
        pose: WaterPose,
        read_depth: impl FnOnce() -> Option<f32>,
    ) -> bool {
        if self
            .samples
            .get(&source)
            .is_some_and(|last| last.pose == pose)
        {
            return false;
        }
        let wet = read_depth().is_some_and(|depth| depth > 0.4 * pose.height);
        self.samples
            .insert(source, Sample { pose, wet })
            .is_some_and(|last| last.pose.owner == pose.owner && last.wet != wet)
    }

    fn play(audio: &mut ViewerAudio, source: SourceSoundOwner, feet: Vec3) -> anyhow::Result<bool> {
        // A fast return crossing while the previous splash is live is dropped.
        if audio.source_kit_playing(source, SPLASH_KIT) {
            return Ok(false);
        }
        audio
            .source_play_kit(
                SPLASH_KIT,
                Some(feet.to_array()),
                Bus::Sfx,
                SourcePlay {
                    source: Some(source),
                    ..Default::default()
                },
            )
            .map(|voice| voice.is_some())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame(
        &mut self,
        world: &WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        actors: &[ActorEntity],
        frames: &BTreeMap<NodeHandle, super::ActorAudioFrame>,
        cues: &mut u64,
        failures: &mut Vec<String>,
    ) {
        let scene = world.client_actor_scene_handle();
        let objects = session.objects();
        let creatures = &session.catalogs.creatures;
        self.samples.retain(|source, sample| {
            source.scene == scene
                && frames
                    .get(&source.entity)
                    .is_some_and(|frame| frame.model.owner == Some(sample.pose.owner))
        });
        for actor in actors {
            if actor.retiring || !matches!(actor.kind, EntityKind::Unit | EntityKind::Player) {
                continue;
            }
            let Some(owner) = actor.owner else { continue };
            let Some(record) = objects
                .object(owner.guid)
                .filter(|r| r.allocation == owner.allocation)
            else {
                continue;
            };
            let Some(frame) = frames.get(&actor.entity).map(|sample| &sample.model) else {
                continue;
            };
            let display_id = record
                .fields
                .unit_native_displayid()
                .and_then(|id| u32::try_from(id).ok())
                .filter(|id| *id != 0)
                .or(frame.display);
            let height = Display {
                collision_height: display_id.and_then(|id| creatures.collision_height(id)),
                display_scale: display_id.and_then(|id| creatures.display_scale(id)),
                ..Default::default()
            }
            .collision_height(record.motion.scale());
            let pose = WaterPose {
                owner,
                body: frame.root,
                feet: frame.origin,
                height,
            };
            let source = SourceSoundOwner {
                scene,
                entity: frame.entity,
            };
            if self.observe(source, pose, || world.client_actor_water_depth(frame)) {
                match Self::play(audio, source, pose.feet) {
                    Ok(true) => *cues += 1,
                    Ok(false) => {}
                    Err(error) => {
                        let message = format!("water splash kit {SPLASH_KIT}: {error:#}");
                        if !failures.contains(&message) {
                            failures.push(message);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myth::assets::{AssetServer, SceneManager};

    fn owner() -> SourceSoundOwner {
        let mut scenes = SceneManager::new(AssetServer::new());
        let scene = scenes.create_scene();
        let entity = scenes.get_scene_mut(scene).unwrap().create_node();
        SourceSoundOwner { scene, entity }
    }

    fn pose(source: SourceSoundOwner, y: f32, height: f32) -> WaterPose {
        WaterPose {
            owner: Owner {
                guid: 42,
                allocation: 1,
            },
            body: Some(source.entity),
            feet: Vec3::Y * y,
            height,
        }
    }

    #[test]
    fn depth_crossing_uses_the_live_height_and_arms_each_allocation_silently() {
        let source = owner();
        let mut splashes = WaterSplashes::default();
        let edge = pose(source, 0., 2.5);
        assert!(
            !splashes.observe(source, edge, || Some(1.)),
            "the threshold itself is dry"
        );
        assert!(!splashes.observe(source, edge, || panic!(
            "unchanged feet and height must not query"
        )));
        let deep = pose(source, -0.25, 2.5);
        assert!(
            splashes.observe(source, deep, || Some(1.25)),
            "entry crosses the line"
        );
        let tall = pose(source, -0.25, 5.);
        assert!(
            splashes.observe(source, tall, || Some(1.25)),
            "a height change can cross the line"
        );
        let mut replacement = deep;
        replacement.owner.allocation = 2;
        assert!(
            !splashes.observe(source, replacement, || Some(1.25)),
            "a new allocation arms silently"
        );
        replacement.feet = edge.feet;
        assert!(
            splashes.observe(source, replacement, || None),
            "exit crosses the line"
        );
    }

    #[test]
    #[ignore = "requires installed MPQs and WOW_NOSOUND=1; original positioned splash through the silent mixer"]
    fn installed_waist_depth_crossings_play_the_source_splash_and_drop_busy_reversals() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let data = benilla_formats::wow_data().expect("installed MPQs");
        let mut audio = ViewerAudio::open(&data).expect("original sound catalog and mixer");
        assert!(!audio.status().device_active);
        let source = owner();
        let dry = pose(source, 0., 2.5);
        let wet = pose(source, -0.25, 2.5);
        let mut splashes = WaterSplashes::default();
        let baseline = audio.stats().played;
        assert!(!splashes.observe(source, dry, || Some(1.)));
        assert!(splashes.observe(source, wet, || Some(1.25)));
        assert!(WaterSplashes::play(&mut audio, source, wet.feet).unwrap());
        assert!(audio.source_kit_playing(source, SPLASH_KIT));
        assert!(audio
            .source_observed_channels()
            .iter()
            .any(|(kit, _, position, _, owner)| {
                *kit == SPLASH_KIT
                    && *position == Some(wet.feet.to_array())
                    && *owner == Some(source)
            }));
        assert!(splashes.observe(source, dry, || Some(1.)));
        assert!(!WaterSplashes::play(&mut audio, source, dry.feet).unwrap());
        assert_eq!(audio.stats().played, baseline + 1);
        let energy: f32 = audio
            .capture_model_pcm(audio.status().sample_rate as usize)
            .unwrap()
            .iter()
            .map(|p| p[0] * p[0] + p[1] * p[1])
            .sum();
        assert!(
            energy > 0.001,
            "the original positioned sample must contribute PCM"
        );
        audio.source_stop_kit(source, SPLASH_KIT);
        assert!(
            !splashes.observe(source, dry, || Some(1.)),
            "the suppressed exit is not replayed"
        );
        assert!(splashes.observe(source, wet, || Some(1.25)));
        assert!(WaterSplashes::play(&mut audio, source, wet.feet).unwrap());
        audio.source_stop_kit(source, SPLASH_KIT);
        assert!(splashes.observe(source, dry, || Some(1.)));
        assert!(
            WaterSplashes::play(&mut audio, source, dry.feet).unwrap(),
            "a later exit plays"
        );
    }
}
